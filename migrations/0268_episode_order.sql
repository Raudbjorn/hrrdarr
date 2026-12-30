ALTER TABLE series ADD COLUMN episode_order TEXT NOT NULL DEFAULT 'aired' CHECK (episode_order IN ('aired','dvd'));
ALTER TABLE series ADD COLUMN dvd_mapping TEXT CHECK (dvd_mapping IS NULL OR json_valid(dvd_mapping));
