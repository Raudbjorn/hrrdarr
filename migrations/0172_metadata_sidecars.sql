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
 -- The media file an episode or movie document describes (NULL for a series-level document).
 media_path TEXT CHECK(media_path IS NULL OR (typeof(media_path)='text' AND length(CAST(media_path AS BLOB)) BETWEEN 2 AND 4096 AND substr(media_path,1,1)='/')),
 -- 1 once that media file left the library: the worker removes the document if it is still ours.
 retired INTEGER NOT NULL DEFAULT 0 CHECK(typeof(retired)='integer' AND retired IN (0,1)),
 written_at INTEGER NOT NULL CHECK(typeof(written_at)='integer' AND written_at BETWEEN 0 AND 9007199254740991),
 CHECK(sha256 IS NOT NULL OR pending_sha256 IS NOT NULL)
);
CREATE INDEX metadata_files_owner ON metadata_files(media_type,owner_id);
CREATE INDEX metadata_files_media ON metadata_files(media_path) WHERE media_path IS NOT NULL;
CREATE INDEX metadata_files_retired ON metadata_files(written_at) WHERE retired=1;

-- One durable write job per series or movie. Imports and refreshes coalesce into it; it stays
-- `pending` until a pass writes every document, so an interrupted pass simply runs again (writes are
-- idempotent). A transient failure backs off; a failure no retry can fix by itself (a user-owned file
-- in the way, a file shape the format cannot express) is `failed` at once and waits for a retry or the
-- next import or refresh. `generation` changes with every enqueue, so a pass only settles the job it
-- started with: an import during the pass leaves the job pending for another one. A pass has a time
-- budget; one that runs out records where it stopped (`resume_consumer`, `resume_target`, and
-- `resume_episode` for an episode document) and the
-- next pass continues there, carrying the first failure in `last_error` while the job stays pending.
CREATE TABLE metadata_write_jobs (
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 owner_id INTEGER NOT NULL CHECK(typeof(owner_id)='integer' AND owner_id BETWEEN 1 AND 9007199254740991),
 reason TEXT NOT NULL CHECK(reason IN ('import','refresh','retry','rename')),
 state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','failed')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempts)='integer' AND attempts BETWEEN 0 AND 5),
 next_attempt_at INTEGER NOT NULL DEFAULT 0 CHECK(typeof(next_attempt_at)='integer' AND next_attempt_at BETWEEN 0 AND 9007199254740991),
 last_error TEXT CHECK(last_error IS NULL OR (typeof(last_error)='text' AND length(last_error) BETWEEN 1 AND 64)),
 last_path TEXT CHECK(last_path IS NULL OR (typeof(last_path)='text' AND length(CAST(last_path AS BLOB)) BETWEEN 1 AND 4096)),
 resume_consumer INTEGER NOT NULL DEFAULT 0 CHECK(typeof(resume_consumer)='integer' AND resume_consumer BETWEEN 0 AND 3),
 resume_target INTEGER NOT NULL DEFAULT 0 CHECK(typeof(resume_target)='integer' AND resume_target BETWEEN 0 AND 10001),
 resume_episode INTEGER CHECK(resume_episode IS NULL OR (typeof(resume_episode)='integer' AND resume_episode BETWEEN 1 AND 9007199254740991)),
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
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_write_job_import_movie AFTER INSERT ON import_history
WHEN NEW.media_type='movie' AND EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='movies' AND enabled=1)
BEGIN
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 VALUES('movies',NEW.movie_id,'import',CAST(strftime('%s','now') AS INTEGER))
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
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
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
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

-- Moves and renames carry the records with the files, so a moved document stays hrrdarr's, and queue a
-- pass (a Plex mapping names relative paths). Stale records already at a destination are dropped
-- first: the move itself guaranteed nothing was there, and a key clash must never abort a rename.
CREATE TRIGGER metadata_files_series_moved AFTER UPDATE OF path ON series WHEN NEW.path IS NOT OLD.path
BEGIN
 DELETE FROM metadata_files WHERE substr(path,1,length(NEW.path)+1)=NEW.path||'/'
  AND substr(path,1,length(OLD.path)+1)!=OLD.path||'/';
 UPDATE metadata_files SET path=NEW.path||substr(path,length(OLD.path)+1),
  media_path=CASE WHEN substr(media_path,1,length(OLD.path)+1)=OLD.path||'/' THEN NEW.path||substr(media_path,length(OLD.path)+1) ELSE media_path END
 WHERE media_type='tv' AND owner_id=NEW.id AND substr(path,1,length(OLD.path)+1)=OLD.path||'/';
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 SELECT 'tv',NEW.id,'rename',CAST(strftime('%s','now') AS INTEGER) WHERE EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='tv' AND enabled=1)
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_files_movie_moved AFTER UPDATE OF path ON movies WHEN NEW.path IS NOT OLD.path
BEGIN
 DELETE FROM metadata_files WHERE substr(path,1,length(NEW.path)+1)=NEW.path||'/'
  AND substr(path,1,length(OLD.path)+1)!=OLD.path||'/';
 UPDATE metadata_files SET path=NEW.path||substr(path,length(OLD.path)+1),
  media_path=CASE WHEN substr(media_path,1,length(OLD.path)+1)=OLD.path||'/' THEN NEW.path||substr(media_path,length(OLD.path)+1) ELSE media_path END
 WHERE media_type='movies' AND owner_id=NEW.id AND substr(path,1,length(OLD.path)+1)=OLD.path||'/';
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 SELECT 'movies',NEW.id,'rename',CAST(strftime('%s','now') AS INTEGER) WHERE EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='movies' AND enabled=1)
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
-- A renamed media file: its documents now describe the new path. The rename moved same-stem sidecars
-- itself and journals each move in rename_items.sidecars_json; the records follow those moves.
-- Retired documents stay with the file they described: an import that replaces a movie file in place
-- retires the old file's documents first, and they must not follow the row to the new file.
-- An upgrade moves the replaced episode file's row into its recovery artifact (import/fs.rs names it
-- `.hrrdarr-replaced-<operation>[-<file>]/original`); the file left the library there, so its documents
-- retire instead of following it, as Sonarr deletes a replaced file's extras.
CREATE TRIGGER metadata_files_episode_file_moved AFTER UPDATE OF path ON episode_files WHEN NEW.path IS NOT OLD.path
BEGIN
 UPDATE metadata_files SET retired=1 WHERE media_path=OLD.path AND NEW.path GLOB '*/.hrrdarr-replaced-*/original';
 UPDATE metadata_files SET media_path=NEW.path WHERE media_path=OLD.path AND retired=0;
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 SELECT 'tv',NEW.series_id,'rename',CAST(strftime('%s','now') AS INTEGER) WHERE EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='tv' AND enabled=1)
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_files_movie_file_moved AFTER UPDATE OF path ON movie_files WHEN NEW.path IS NOT OLD.path
BEGIN
 UPDATE metadata_files SET media_path=NEW.path WHERE media_path=OLD.path AND retired=0;
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 SELECT 'movies',NEW.movie_id,'rename',CAST(strftime('%s','now') AS INTEGER) WHERE EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='movies' AND enabled=1)
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_files_sidecars_renamed AFTER UPDATE OF state ON rename_items
WHEN NEW.state='committed' AND OLD.state IS NOT 'committed' AND NEW.kind='file' AND json_array_length(NEW.sidecars_json)>0
BEGIN
 DELETE FROM metadata_files WHERE path IN (SELECT json_extract(value,'$.new') FROM json_each(NEW.sidecars_json))
  AND path NOT IN (SELECT json_extract(value,'$.old') FROM json_each(NEW.sidecars_json));
 UPDATE metadata_files SET path=(SELECT json_extract(j.value,'$.new') FROM json_each(NEW.sidecars_json) j WHERE json_extract(j.value,'$.old')=metadata_files.path)
 WHERE path IN (SELECT json_extract(value,'$.old') FROM json_each(NEW.sidecars_json));
END;
-- A media file that leaves the library retires the documents describing it. Nothing is deleted here;
-- the worker removes each one only if its bytes are still hrrdarr's, and keeps it if the path is back
-- in the library by then (a rescan that replaced the record) or a new write claimed it.
CREATE TRIGGER metadata_files_episode_file_gone AFTER DELETE ON episode_files
BEGIN
 UPDATE metadata_files SET retired=1 WHERE media_path=OLD.path;
END;
CREATE TRIGGER metadata_files_movie_file_gone AFTER DELETE ON movie_files
BEGIN
 UPDATE metadata_files SET retired=1 WHERE media_path=OLD.path;
END;
