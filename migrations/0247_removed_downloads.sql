-- What the user wants to happen with the release once an unfinished download is removed.
ALTER TABLE client_controls ADD COLUMN blocklist INTEGER NOT NULL DEFAULT 0 CHECK(blocklist IN (0,1));
ALTER TABLE client_controls ADD COLUMN search INTEGER NOT NULL DEFAULT 0 CHECK(search IN (0,1));
