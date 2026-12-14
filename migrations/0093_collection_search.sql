-- Collection search-on-add (issue #55). The intent is an outbox row committed in the same
-- transaction as the library addition, so a crash between adding a movie and submitting its
-- search cannot lose it. One intent per added movie; its history lives as long as the movie.
CREATE TABLE collection_search_requests (
 movie_id INTEGER PRIMARY KEY REFERENCES movies(id) ON DELETE CASCADE,
 collection_id INTEGER REFERENCES movie_collections(id) ON DELETE SET NULL,
 refresh_command_id TEXT REFERENCES collection_refresh_commands(id) ON DELETE SET NULL,
 -- The metadata refresh that must succeed before the search is admitted: a graph addition only
 -- knows the movie's title and year, and background decisions need its release facts.
 metadata_command_id TEXT REFERENCES metadata_refresh_commands(id) ON DELETE SET NULL,
 -- Failed metadata refreshes so far; the intent settles as metadata_unavailable at the limit.
 metadata_attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(metadata_attempts)='integer' AND metadata_attempts BETWEEN 0 AND 5),
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','admitted','skipped')),
 skip_reason TEXT CHECK(skip_reason IS NULL OR skip_reason IN ('not_monitored','excluded','metadata_unavailable')),
 next_attempt_at INTEGER NOT NULL CHECK(typeof(next_attempt_at)='integer' AND next_attempt_at>=0),
 error_code TEXT CHECK(error_code IS NULL OR (typeof(error_code)='text' AND length(error_code) BETWEEN 1 AND 64)),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at>=0),
 settled_at INTEGER CHECK(settled_at IS NULL OR (typeof(settled_at)='integer' AND settled_at>=0)),
 CHECK((status='pending' AND settled_at IS NULL AND skip_reason IS NULL)
  OR (status='admitted' AND settled_at IS NOT NULL AND error_code IS NULL AND skip_reason IS NULL)
  OR (status='skipped' AND settled_at IS NOT NULL AND error_code IS NULL AND skip_reason IS NOT NULL))
);
CREATE INDEX collection_search_requests_ready ON collection_search_requests(status,next_attempt_at,movie_id);
CREATE INDEX collection_search_requests_collection ON collection_search_requests(collection_id) WHERE collection_id IS NOT NULL;
CREATE INDEX collection_search_requests_refresh ON collection_search_requests(refresh_command_id) WHERE refresh_command_id IS NOT NULL;
-- Storage refuses an intent the collection policy did not request: the movie must be a member of
-- a monitored collection whose search_on_add is enabled at the moment of the addition.
CREATE TRIGGER collection_search_requests_insert BEFORE INSERT ON collection_search_requests BEGIN
 SELECT CASE WHEN NEW.status!='pending' OR NEW.collection_id IS NULL OR NOT EXISTS(
  SELECT 1 FROM movies m JOIN movie_collection_members cm ON cm.metadata_id=m.metadata_id
   JOIN movie_collection_settings s ON s.collection_id=cm.collection_id
  WHERE m.id=NEW.movie_id AND cm.collection_id=NEW.collection_id AND s.monitored=1 AND s.search_on_add=1)
 THEN RAISE(ABORT,'collection search intent requires a search-on-add collection member') END;
END;
-- Pending intents may record retry state; settling is one-way. Provenance may only be cleared by
-- its foreign keys.
CREATE TRIGGER collection_search_requests_update BEFORE UPDATE ON collection_search_requests BEGIN
 SELECT CASE WHEN NEW.movie_id IS NOT OLD.movie_id
  OR (NEW.collection_id IS NOT OLD.collection_id AND NEW.collection_id IS NOT NULL)
  OR (NEW.refresh_command_id IS NOT OLD.refresh_command_id AND NEW.refresh_command_id IS NOT NULL)
  OR NEW.created_at IS NOT OLD.created_at
  OR NEW.metadata_attempts < OLD.metadata_attempts
  OR (OLD.status!='pending' AND (NEW.status IS NOT OLD.status OR NEW.settled_at IS NOT OLD.settled_at
   OR NEW.skip_reason IS NOT OLD.skip_reason OR NEW.error_code IS NOT OLD.error_code
   OR NEW.metadata_attempts IS NOT OLD.metadata_attempts
   OR (NEW.metadata_command_id IS NOT OLD.metadata_command_id AND NEW.metadata_command_id IS NOT NULL)))
 THEN RAISE(ABORT,'collection search intent is immutable once settled') END;
END;

-- Background authority for admitted collection searches. As with import-list searches, the marker
-- lives as long as the search command so deleting the movie, the collection or the intent can
-- never promote a background search into the explicit user-search exception.
CREATE TABLE collection_search_commands (
 command_id TEXT PRIMARY KEY REFERENCES search_commands(id) ON DELETE CASCADE,
 movie_id INTEGER REFERENCES collection_search_requests(movie_id) ON DELETE SET NULL
);
CREATE INDEX collection_search_commands_movie ON collection_search_commands(movie_id);
CREATE TRIGGER collection_search_commands_insert BEFORE INSERT ON collection_search_commands BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM search_commands WHERE id=NEW.command_id AND mode='automatic'
   AND status='queued' AND media_type='movies' AND requested_movie_id=NEW.movie_id)
  OR NOT EXISTS(SELECT 1 FROM collection_search_requests WHERE movie_id=NEW.movie_id AND status='pending')
 THEN RAISE(ABORT,'background search requires pending collection admission') END;
END;
CREATE TRIGGER collection_search_commands_update BEFORE UPDATE ON collection_search_commands
 WHEN NEW.command_id IS NOT OLD.command_id OR (NEW.movie_id IS NOT OLD.movie_id AND NEW.movie_id IS NOT NULL)
 BEGIN SELECT RAISE(ABORT,'background search authority is immutable'); END;
CREATE TRIGGER collection_search_commands_delete BEFORE DELETE ON collection_search_commands
 WHEN EXISTS(SELECT 1 FROM search_commands WHERE id=OLD.command_id)
 BEGIN SELECT RAISE(ABORT,'background search authority lasts until command deletion'); END;

-- collection_refresh_commands.searches_pending keeps its name so every supported lineage keeps an
-- identical table shape. From this migration on it stores intents a refresh committed (exposed as
-- `searches_requested`); outstanding work is derived from the intents above. Historical counts
-- were never backed by an intent and are not outstanding.
