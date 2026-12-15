-- Older commands did not distinguish unavailable responses from other failed lookups.
ALTER TABLE collection_refresh_commands ADD COLUMN unavailable INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(unavailable)='integer' AND unavailable BETWEEN 0 AND collections_failed);
