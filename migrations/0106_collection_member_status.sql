-- A legacy or discovery-only relationship supplies no release evidence.
ALTER TABLE movie_collection_members ADD COLUMN release_status TEXT
    CHECK(release_status IN ('announced','in_cinemas','released'));
