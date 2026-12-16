-- One opt-in settings record per supported domain and consumer. A settings
-- change does not enqueue writes or grant authority over any existing file.
CREATE TABLE metadata_consumers (
    media_type TEXT NOT NULL,
    implementation TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(typeof(enabled)='integer' AND enabled IN (0,1)),
    episode_mappings INTEGER NOT NULL DEFAULT 0 CHECK(typeof(episode_mappings)='integer' AND episode_mappings IN (0,1)),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
    PRIMARY KEY(media_type,implementation),
    CHECK((media_type='tv' AND implementation='plex')
       OR (media_type='movies' AND implementation='mediabrowser' AND episode_mappings=0))
);
INSERT INTO metadata_consumers(media_type,implementation) VALUES ('tv','plex'),('movies','mediabrowser');
