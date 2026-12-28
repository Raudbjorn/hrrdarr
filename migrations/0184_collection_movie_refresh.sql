-- A graph can add more titles than fit in the worker pool. Drain intents across ticks.
CREATE TABLE collection_movie_refreshes (
 movie_id INTEGER PRIMARY KEY REFERENCES movies(id) ON DELETE CASCADE,
 admitted INTEGER NOT NULL DEFAULT 0 CHECK(admitted IN (0,1))
) STRICT;
CREATE INDEX collection_movie_refresh_due ON collection_movie_refreshes(movie_id) WHERE admitted=0;
