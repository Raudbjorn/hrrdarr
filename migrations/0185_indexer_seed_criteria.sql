-- How long torrents from one indexer must seed, per application. A torrent client that supports
-- limits gets them with the torrent; NULL leaves the client's own setting in place.
CREATE TABLE indexer_seed_criteria (
    provider_id TEXT NOT NULL,
    media_type TEXT NOT NULL,
    ratio REAL CHECK(ratio IS NULL OR (typeof(ratio)='real' AND ratio>0 AND ratio<=9998)),
    minutes INTEGER CHECK(minutes IS NULL OR minutes BETWEEN 1 AND 525600),
    -- 1 uses the season pack limits below for season packs.
    pack_goal INTEGER NOT NULL DEFAULT 0 CHECK(pack_goal IN (0,1)),
    pack_ratio REAL CHECK(pack_ratio IS NULL OR (typeof(pack_ratio)='real' AND pack_ratio>0 AND pack_ratio<=9998)),
    pack_minutes INTEGER CHECK(pack_minutes IS NULL OR pack_minutes BETWEEN 1 AND 525600),
    PRIMARY KEY(provider_id,media_type),
    FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE,
    CHECK(media_type='tv' OR (pack_goal=0 AND pack_ratio IS NULL AND pack_minutes IS NULL))
) STRICT;
CREATE TRIGGER indexer_seed_criteria_owner BEFORE INSERT ON indexer_seed_criteria
WHEN NOT EXISTS (
    SELECT 1 FROM provider_scopes s JOIN provider_implementations i ON i.implementation=s.implementation
    WHERE s.provider_id=NEW.provider_id AND s.media_type=NEW.media_type AND i.kind='indexer' AND i.protocol='torrent'
)
BEGIN SELECT RAISE(ABORT,'invalid seed criteria scope'); END;
