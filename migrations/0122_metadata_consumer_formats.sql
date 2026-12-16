-- Preserve the two opt-in settings (including optimistic concurrency tokens)
-- while expanding the domain-specific implementation allowlist.
CREATE TABLE metadata_consumers_next (
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    implementation TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(typeof(enabled)='integer' AND enabled IN (0,1)),
    episode_mappings INTEGER NOT NULL DEFAULT 0 CHECK(typeof(episode_mappings)='integer' AND episode_mappings IN (0,1)),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
    PRIMARY KEY(media_type,implementation),
    CHECK((media_type='tv' AND implementation='plex')
       OR (episode_mappings=0 AND ((media_type='movies' AND implementation='mediabrowser')
           OR implementation IN ('kodi','wdtv','roksbox'))))
);
INSERT INTO metadata_consumers_next(media_type,implementation,enabled,episode_mappings,revision)
    SELECT media_type,implementation,enabled,episode_mappings,revision FROM metadata_consumers;
DROP TABLE metadata_consumers;
ALTER TABLE metadata_consumers_next RENAME TO metadata_consumers;
INSERT INTO metadata_consumers(media_type,implementation) VALUES
    ('tv','kodi'),('movies','kodi'),('tv','wdtv'),('movies','wdtv'),('tv','roksbox'),('movies','roksbox');
