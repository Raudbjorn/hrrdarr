ALTER TABLE search_commands ADD COLUMN interactive_season INTEGER
    CHECK (interactive_season IS NULL OR
        (mode = 'interactive' AND media_type = 'tv' AND interactive_season BETWEEN 0 AND 65535));
