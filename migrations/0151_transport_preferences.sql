-- Per-mount configuration only. These values do not authorize remote file removal.
CREATE TABLE transport_preferences (
    provider_id TEXT NOT NULL,
    media_type TEXT NOT NULL,
    season_search_age INTEGER CHECK (season_search_age IS NULL OR
        (media_type='tv' AND typeof(season_search_age)='integer' AND season_search_age BETWEEN 0 AND 2147483647)),
    remove_completed INTEGER CHECK (remove_completed IN (0,1)),
    remove_failed INTEGER CHECK (remove_failed IN (0,1)),
    PRIMARY KEY(provider_id,media_type),
    FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
CREATE TRIGGER transport_preferences_owner BEFORE INSERT ON transport_preferences
WHEN NOT EXISTS (
    SELECT 1 FROM provider_scopes s JOIN provider_implementations i ON i.implementation=s.implementation
    WHERE s.provider_id=NEW.provider_id AND s.media_type=NEW.media_type AND
    ((i.kind='indexer' AND NEW.season_search_age IS NOT NULL AND NEW.remove_completed IS NULL AND NEW.remove_failed IS NULL)
      OR (i.kind='download_client' AND NEW.season_search_age IS NULL AND NEW.remove_completed IS NOT NULL AND NEW.remove_failed IS NOT NULL))
)
BEGIN SELECT RAISE(ABORT,'invalid provider preference scope'); END;
CREATE TRIGGER transport_preferences_immutable BEFORE UPDATE ON transport_preferences
BEGIN SELECT RAISE(ABORT,'replace transport preferences'); END;
