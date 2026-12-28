-- Provider artwork belongs to a season or an episode, never to its current file.
CREATE TABLE season_posters (
    series_id INTEGER NOT NULL,
    season INTEGER NOT NULL,
    url TEXT NOT NULL CHECK(length(url) BETWEEN 1 AND 2048),
    PRIMARY KEY(series_id, season),
    FOREIGN KEY(series_id, season) REFERENCES seasons(series_id, number) ON DELETE CASCADE
);
CREATE TABLE episode_stills (
    episode_id INTEGER PRIMARY KEY REFERENCES episodes(id) ON DELETE CASCADE,
    url TEXT NOT NULL CHECK(length(url) BETWEEN 1 AND 2048)
);

ALTER TABLE movie_metadata ADD COLUMN regional_certifications_json TEXT
    CHECK(regional_certifications_json IS NULL OR (length(CAST(regional_certifications_json AS BLOB))<=262144
        AND json_valid(regional_certifications_json) AND json_type(regional_certifications_json)='object'));
ALTER TABLE movie_metadata ADD COLUMN localized_plots_json TEXT
    CHECK(localized_plots_json IS NULL OR (length(CAST(localized_plots_json AS BLOB))<=262144
        AND json_valid(localized_plots_json) AND json_type(localized_plots_json)='object'));
