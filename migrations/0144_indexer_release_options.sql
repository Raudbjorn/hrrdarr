-- Missing rows retain the pre-upgrade behaviour. Scope replacement removes its
-- policy in the same transaction, including on disabled snapshot imports.
CREATE TABLE indexer_release_options (
    provider_id TEXT NOT NULL,
    media_type TEXT NOT NULL,
    implementation TEXT NOT NULL CHECK (implementation IN ('torznab','torrentrss','nyaa','fanzub','iptorrents','filelist','hdbits','passthepopcorn','torrentpotato')),
    minimum_seeders INTEGER CHECK (minimum_seeders IS NULL OR (implementation='torznab' AND typeof(minimum_seeders)='integer' AND minimum_seeders BETWEEN 0 AND 1000000)),
    required_flags TEXT NOT NULL DEFAULT '[]' CHECK (length(required_flags)<=128 AND json_valid(required_flags) AND json_type(required_flags)='array' AND json_array_length(required_flags)<=10 AND (media_type='movies' OR json_array_length(required_flags)=0)),
    allow_zero_size INTEGER CHECK (allow_zero_size IS NULL OR (implementation='torrentrss' AND allow_zero_size IN (0,1))),
    anime_categories TEXT NOT NULL DEFAULT '[]' CHECK (length(anime_categories)<=1024 AND json_valid(anime_categories) AND json_type(anime_categories)='array' AND json_array_length(anime_categories)<=64 AND ((implementation='filelist' AND media_type='tv') OR json_array_length(anime_categories)=0)),
    anime_standard_format_search INTEGER NOT NULL DEFAULT 0 CHECK (anime_standard_format_search=0 OR (anime_standard_format_search=1 AND media_type='tv' AND implementation IN ('nyaa','fanzub'))),
    codecs TEXT NOT NULL DEFAULT '[]' CHECK (length(codecs)<=64 AND json_valid(codecs) AND json_type(codecs)='array' AND json_array_length(codecs)<=5 AND (implementation='hdbits' OR json_array_length(codecs)=0)),
    mediums TEXT NOT NULL DEFAULT '[]' CHECK (length(mediums)<=64 AND json_valid(mediums) AND json_type(mediums)='array' AND json_array_length(mediums)<=5 AND (implementation='hdbits' OR json_array_length(mediums)=0)),
    PRIMARY KEY(provider_id,media_type),
    FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
CREATE TRIGGER indexer_release_options_owner BEFORE INSERT ON indexer_release_options
WHEN NOT EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND implementation=NEW.implementation)
BEGIN SELECT RAISE(ABORT,'indexer options require a matching scope'); END;
CREATE TRIGGER indexer_release_options_immutable BEFORE UPDATE ON indexer_release_options
BEGIN SELECT RAISE(ABORT,'replace indexer options with their scope'); END;

CREATE TABLE indexer_options (
    media_type TEXT PRIMARY KEY NOT NULL CHECK(media_type IN ('tv','movies')),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0),
    minimum_age_minutes INTEGER NOT NULL DEFAULT 0 CHECK(minimum_age_minutes BETWEEN 0 AND 2147483647),
    retention_days INTEGER NOT NULL DEFAULT 0 CHECK(retention_days BETWEEN 0 AND 2147483647),
    maximum_size_mib INTEGER NOT NULL DEFAULT 0 CHECK(maximum_size_mib BETWEEN 0 AND 2147483647),
    prefer_indexer_flags INTEGER NOT NULL DEFAULT 0 CHECK(prefer_indexer_flags IN (0,1)),
    allow_hardcoded_subs INTEGER NOT NULL DEFAULT 0 CHECK(allow_hardcoded_subs IN (0,1)),
    whitelisted_hardcoded_subs TEXT NOT NULL DEFAULT '' CHECK(length(CAST(whitelisted_hardcoded_subs AS BLOB))<=1024),
    CHECK(media_type='movies' OR (prefer_indexer_flags=0 AND allow_hardcoded_subs=0 AND whitelisted_hardcoded_subs=''))
) STRICT;
INSERT INTO indexer_options(media_type) VALUES ('tv'),('movies');

-- Only catalog-validated TV identities participate in IMDb searches. Older
-- series retain title/TVDB fallback until the next metadata refresh.
ALTER TABLE series ADD COLUMN imdb_id TEXT CHECK (imdb_id IS NULL OR (
    length(imdb_id) BETWEEN 9 AND 12 AND substr(imdb_id,1,2)='tt'
    AND substr(imdb_id,3) NOT GLOB '*[^0-9]*' AND substr(imdb_id,3) GLOB '*[1-9]*'));
