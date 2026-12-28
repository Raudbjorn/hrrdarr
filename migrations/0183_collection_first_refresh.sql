-- Retain known members after an outage without treating them as a complete list.
ALTER TABLE movie_collections ADD COLUMN refresh_failed INTEGER NOT NULL DEFAULT 0 CHECK(refresh_failed IN (0,1));
CREATE INDEX collection_first_refresh ON movie_collections(id) WHERE tmdb_id IS NOT NULL AND graph_complete=0 AND refresh_failed=0;
-- Historical commands keep their original scope even if the collection is removed.
ALTER TABLE collection_refresh_commands ADD COLUMN collection_id INTEGER CHECK(collection_id BETWEEN 1 AND 9007199254740991);
