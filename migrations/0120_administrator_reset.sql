-- Pending recovery leaves existing access in place until a direct local reset succeeds.
CREATE TABLE administrator_reset (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1) REFERENCES administrator(singleton) ON DELETE CASCADE,
    digest TEXT NOT NULL CHECK(length(digest)=64 AND digest NOT GLOB '*[^0-9a-f]*'),
    expires_at INTEGER NOT NULL CHECK(typeof(expires_at)='integer' AND expires_at>0)
);
