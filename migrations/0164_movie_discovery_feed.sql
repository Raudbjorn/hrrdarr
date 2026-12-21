-- Movie discovery sources beyond import lists (issue #122).
--
-- Recommendations come from each catalog movie's metadata resource and are replaced whenever a
-- refresh supplies them; the feed ranks the ones that library movies recommend.
CREATE TABLE movie_recommendations (
 metadata_id INTEGER NOT NULL REFERENCES movie_metadata(id) ON DELETE CASCADE,
 tmdb_id INTEGER NOT NULL CHECK(typeof(tmdb_id)='integer' AND tmdb_id BETWEEN 1 AND 2147483647),
 position INTEGER NOT NULL CHECK(typeof(position)='integer' AND position BETWEEN 0 AND 199),
 PRIMARY KEY(metadata_id,tmdb_id),
 UNIQUE(metadata_id,position)
) WITHOUT ROWID;
CREATE INDEX movie_recommendations_target ON movie_recommendations(tmdb_id);

-- The remote feed is a snapshot written only by an explicit refresh, never by a page read. The
-- revision advances with every committed refresh so a client can tell that its page is stale.
-- Each source records when it was last fetched successfully; NULL means never.
CREATE TABLE movie_discovery_feed (
 id INTEGER PRIMARY KEY CHECK(id=1),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>=1),
 refreshed_at INTEGER NOT NULL CHECK(typeof(refreshed_at)='integer' AND refreshed_at>=0),
 trending_at INTEGER CHECK(trending_at IS NULL OR (typeof(trending_at)='integer' AND trending_at>=0)),
 popular_at INTEGER CHECK(popular_at IS NULL OR (typeof(popular_at)='integer' AND popular_at>=0)),
 recommendations_at INTEGER CHECK(recommendations_at IS NULL OR (typeof(recommendations_at)='integer' AND recommendations_at>=0))
);
-- One row per movie across every remote source; a rank marks membership in a source and keeps
-- the source's order. Image URLs are private provider facts for the artwork cache.
CREATE TABLE movie_discovery_candidates (
 tmdb_id INTEGER PRIMARY KEY CHECK(typeof(tmdb_id)='integer' AND tmdb_id BETWEEN 1 AND 2147483647),
 title TEXT NOT NULL CHECK(typeof(title)='text' AND length(title) BETWEEN 1 AND 1024),
 year INTEGER CHECK(year IS NULL OR (typeof(year)='integer' AND year BETWEEN 1 AND 9999)),
 imdb_id TEXT CHECK(imdb_id IS NULL OR (typeof(imdb_id)='text' AND imdb_id GLOB 'tt[0-9]*' AND length(imdb_id) BETWEEN 9 AND 12)),
 poster_url TEXT CHECK(poster_url IS NULL OR (typeof(poster_url)='text' AND length(poster_url) BETWEEN 9 AND 2048 AND substr(poster_url,1,8)='https://')),
 fanart_url TEXT CHECK(fanart_url IS NULL OR (typeof(fanart_url)='text' AND length(fanart_url) BETWEEN 9 AND 2048 AND substr(fanart_url,1,8)='https://')),
 trending_rank INTEGER CHECK(trending_rank IS NULL OR (typeof(trending_rank)='integer' AND trending_rank BETWEEN 0 AND 99)),
 popular_rank INTEGER CHECK(popular_rank IS NULL OR (typeof(popular_rank)='integer' AND popular_rank BETWEEN 0 AND 99)),
 recommendation_rank INTEGER CHECK(recommendation_rank IS NULL OR (typeof(recommendation_rank)='integer' AND recommendation_rank BETWEEN 0 AND 99)),
 -- Library movies that recommended this one when the feed was refreshed.
 recommended_by INTEGER NOT NULL DEFAULT 0 CHECK(typeof(recommended_by)='integer' AND recommended_by>=0),
 CHECK(trending_rank IS NOT NULL OR popular_rank IS NOT NULL OR recommendation_rank IS NOT NULL),
 CHECK((recommendation_rank IS NULL)=(recommended_by=0))
);

-- RefreshDiscovery: one active run at a time; a run fetches every source within one worker slice.
CREATE TABLE discovery_refresh_commands (
 id TEXT PRIMARY KEY NOT NULL CHECK(typeof(id)='text' AND length(id)=36),
 name TEXT NOT NULL CHECK(name='refresh_discovery'),
 origin TEXT NOT NULL CHECK(origin IN ('manual','automatic')),
 status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','succeeded','failed')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempts)='integer' AND attempts>=0),
 next_attempt_at INTEGER NOT NULL CHECK(typeof(next_attempt_at)='integer' AND next_attempt_at>=0),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at>=0),
 started_at INTEGER CHECK(started_at IS NULL OR (typeof(started_at)='integer' AND started_at>=0)),
 completed_at INTEGER CHECK(completed_at IS NULL OR (typeof(completed_at)='integer' AND completed_at>=0)),
 error_code TEXT CHECK(error_code IS NULL OR error_code IN ('interrupted','storage_error','metadata_unavailable')),
 -- Candidates each source supplied in this run; NULL when the source failed or was not reached.
 trending INTEGER CHECK(trending IS NULL OR (typeof(trending)='integer' AND trending BETWEEN 0 AND 100)),
 popular INTEGER CHECK(popular IS NULL OR (typeof(popular)='integer' AND popular BETWEEN 0 AND 100)),
 recommendations INTEGER CHECK(recommendations IS NULL OR (typeof(recommendations)='integer' AND recommendations BETWEEN 0 AND 100)),
 CHECK((status IN ('queued','running'))=(completed_at IS NULL)),
 CHECK(error_code IS NULL OR status='failed')
);
CREATE UNIQUE INDEX discovery_refresh_active ON discovery_refresh_commands((1)) WHERE status IN ('queued','running');
CREATE INDEX discovery_refresh_history ON discovery_refresh_commands(created_at,id);

-- Provenance of library additions made from discovery, committed with the movie. A requested
-- search-on-add is the authority for one durable search intent in collection_search_requests,
-- which admits it like a collection addition: metadata first, then background-only searches.
CREATE TABLE movie_discovery_additions (
 movie_id INTEGER PRIMARY KEY REFERENCES movies(id) ON DELETE CASCADE,
 search_on_add INTEGER NOT NULL CHECK(search_on_add IN (0,1)),
 feed_revision INTEGER NOT NULL CHECK(typeof(feed_revision)='integer' AND feed_revision>=0),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at>=0)
);
CREATE TRIGGER movie_discovery_additions_update BEFORE UPDATE ON movie_discovery_additions
BEGIN SELECT RAISE(ABORT,'discovery addition provenance is immutable'); END;

-- Storage still refuses an intent no policy requested: a collection intent needs a monitored
-- search-on-add collection member; a discovery intent (no collection, no refresh command) needs a
-- monitored movie whose discovery addition asked for a search.
DROP TRIGGER collection_search_requests_insert;
CREATE TRIGGER collection_search_requests_insert BEFORE INSERT ON collection_search_requests BEGIN
 SELECT CASE WHEN NEW.status!='pending' OR (NEW.collection_id IS NOT NULL AND NOT EXISTS(
  SELECT 1 FROM movies m JOIN movie_collection_members cm ON cm.metadata_id=m.metadata_id
   JOIN movie_collection_settings s ON s.collection_id=cm.collection_id
  WHERE m.id=NEW.movie_id AND cm.collection_id=NEW.collection_id AND s.monitored=1 AND s.search_on_add=1))
 THEN RAISE(ABORT,'collection search intent requires a search-on-add collection member')
 WHEN NEW.collection_id IS NULL AND (NEW.refresh_command_id IS NOT NULL OR NOT EXISTS(
  SELECT 1 FROM movie_discovery_additions a JOIN movies m ON m.id=a.movie_id
  WHERE a.movie_id=NEW.movie_id AND a.search_on_add=1 AND m.monitored=1))
 THEN RAISE(ABORT,'discovery search intent requires a monitored search-on-add discovery addition') END;
END;
