-- Metadata parity (#895): persisted TV seasonType, TV/Movie model columns,
-- Sonarr Cloud scene/daily tables, per-row scene coordinates, and incremental
-- movie changed-ID tracking.

ALTER TABLE series ADD COLUMN season_type TEXT NOT NULL DEFAULT 'official'
    CHECK (typeof(season_type)='text' AND length(season_type) BETWEEN 1 AND 64
           AND season_type NOT GLOB '*[^a-zA-Z0-9_-]*');
DROP TRIGGER live_series_update;
UPDATE series SET season_type='dvd' WHERE episode_order='dvd';
CREATE TRIGGER live_series_update AFTER UPDATE ON series
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','series','updated',NEW.id);
END;

ALTER TABLE series ADD COLUMN tv_rage_id INTEGER
    CHECK (tv_rage_id IS NULL OR (typeof(tv_rage_id)='integer' AND tv_rage_id BETWEEN 1 AND 2147483647));
ALTER TABLE series ADD COLUMN mal_ids TEXT
    CHECK (mal_ids IS NULL OR (typeof(mal_ids)='text' AND length(CAST(mal_ids AS BLOB))<=4096
           AND json_valid(mal_ids) AND json_type(mal_ids)='array' AND json_array_length(mal_ids)<=64));
ALTER TABLE series ADD COLUMN anilist_ids TEXT
    CHECK (anilist_ids IS NULL OR (typeof(anilist_ids)='text' AND length(CAST(anilist_ids AS BLOB))<=4096
           AND json_valid(anilist_ids) AND json_type(anilist_ids)='array' AND json_array_length(anilist_ids)<=64));
ALTER TABLE series ADD COLUMN air_time TEXT
    CHECK (air_time IS NULL OR (typeof(air_time)='text' AND length(CAST(air_time AS BLOB)) BETWEEN 1 AND 32
           AND instr(air_time,char(0))=0));
ALTER TABLE series ADD COLUMN last_aired TEXT
    CHECK (last_aired IS NULL OR (length(last_aired)=10 AND date(last_aired,'+0 days') IS last_aired
           AND substr(last_aired,1,4)<>'0000'));
ALTER TABLE series ADD COLUMN original_title TEXT
    CHECK (original_title IS NULL OR (typeof(original_title)='text'
           AND length(CAST(original_title AS BLOB)) BETWEEN 1 AND 1024 AND instr(original_title,char(0))=0));
ALTER TABLE series ADD COLUMN ratings_votes INTEGER
    CHECK (ratings_votes IS NULL OR (typeof(ratings_votes)='integer' AND ratings_votes BETWEEN 0 AND 9007199254740991));
ALTER TABLE series ADD COLUMN season_types_json TEXT
    CHECK (season_types_json IS NULL OR (typeof(season_types_json)='text'
           AND length(CAST(season_types_json AS BLOB))<=65536 AND json_valid(season_types_json)
           AND json_type(season_types_json)='array' AND json_array_length(season_types_json)<=64));

CREATE TABLE series_translations (
    series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    language TEXT NOT NULL CHECK (typeof(language)='text' AND length(language) BETWEEN 2 AND 16
           AND language NOT GLOB '*[^a-z0-9_-]*'),
    title TEXT NOT NULL CHECK (typeof(title)='text'
           AND length(CAST(title AS BLOB)) BETWEEN 1 AND 1024 AND instr(title,char(0))=0),
    overview TEXT CHECK (overview IS NULL OR (typeof(overview)='text'
           AND length(CAST(overview AS BLOB)) BETWEEN 1 AND 65536 AND instr(overview,char(0))=0)),
    PRIMARY KEY (series_id, language)
) STRICT;

ALTER TABLE seasons ADD COLUMN title TEXT
    CHECK (title IS NULL OR (typeof(title)='text' AND length(CAST(title AS BLOB)) BETWEEN 1 AND 1024
           AND instr(title,char(0))=0));

ALTER TABLE episodes ADD COLUMN aired_after_season_number INTEGER
    CHECK (aired_after_season_number IS NULL OR (typeof(aired_after_season_number)='integer'
           AND aired_after_season_number BETWEEN 0 AND 65535));
ALTER TABLE episodes ADD COLUMN aired_before_season_number INTEGER
    CHECK (aired_before_season_number IS NULL OR (typeof(aired_before_season_number)='integer'
           AND aired_before_season_number BETWEEN 0 AND 65535));
ALTER TABLE episodes ADD COLUMN aired_before_episode_number INTEGER
    CHECK (aired_before_episode_number IS NULL OR (typeof(aired_before_episode_number)='integer'
           AND aired_before_episode_number BETWEEN 0 AND 65535));

ALTER TABLE file_metadata ADD COLUMN release_hash TEXT
    CHECK (release_hash IS NULL OR (typeof(release_hash)='text'
           AND length(CAST(release_hash AS BLOB)) BETWEEN 1 AND 128 AND instr(release_hash,char(0))=0));

ALTER TABLE movie_metadata ADD COLUMN website TEXT
    CHECK (website IS NULL OR (typeof(website)='text'
           AND length(CAST(website AS BLOB)) BETWEEN 1 AND 2048 AND instr(website,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN youtube_trailer_id TEXT
    CHECK (youtube_trailer_id IS NULL OR (typeof(youtube_trailer_id)='text'
           AND length(CAST(youtube_trailer_id AS BLOB)) BETWEEN 1 AND 128 AND instr(youtube_trailer_id,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN popularity REAL
    CHECK (popularity IS NULL OR (typeof(popularity) IN ('real','integer')
           AND popularity >= 0 AND popularity <= 1000000000000));

ALTER TABLE movie_alternative_titles ADD COLUMN source_type TEXT NOT NULL DEFAULT 'tmdb'
    CHECK (typeof(source_type)='text' AND length(source_type) BETWEEN 1 AND 32
           AND source_type NOT GLOB '*[^a-z0-9_-]*');
ALTER TABLE movie_alternative_titles ADD COLUMN source_id INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(source_id)='integer' AND source_id BETWEEN 0 AND 9007199254740991);
ALTER TABLE movie_alternative_titles ADD COLUMN year INTEGER
    CHECK (year IS NULL OR (typeof(year)='integer' AND year BETWEEN 1 AND 9999));

-- Per-row scene coordinates preserving partial, shared, and scene_2 mappings.
CREATE TABLE series_scene_coordinates (
    episode_id INTEGER NOT NULL,
    series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    tvdb_season INTEGER NOT NULL CHECK (typeof(tvdb_season)='integer' AND tvdb_season BETWEEN 0 AND 65535),
    tvdb_episode INTEGER NOT NULL CHECK (typeof(tvdb_episode)='integer' AND tvdb_episode BETWEEN 1 AND 65535),
    tvdb_absolute INTEGER CHECK (tvdb_absolute IS NULL OR (typeof(tvdb_absolute)='integer' AND tvdb_absolute BETWEEN 1 AND 2147483647)),
    scene_season INTEGER NOT NULL CHECK (typeof(scene_season)='integer' AND scene_season BETWEEN 0 AND 65535),
    scene_episode INTEGER NOT NULL CHECK (typeof(scene_episode)='integer' AND scene_episode BETWEEN 1 AND 65535),
    scene_absolute INTEGER CHECK (scene_absolute IS NULL OR (typeof(scene_absolute)='integer' AND scene_absolute BETWEEN 1 AND 2147483647)),
    slot TEXT NOT NULL CHECK (slot IN ('scene','scene_2')),
    source TEXT NOT NULL DEFAULT 'xem' CHECK (source IN ('xem','sonarr')),
    FOREIGN KEY (episode_id, series_id) REFERENCES episodes(id, series_id) ON DELETE CASCADE,
    PRIMARY KEY (series_id, tvdb_season, tvdb_episode, scene_season, scene_episode, slot, source)
) STRICT;
CREATE INDEX series_scene_coordinates_scene
    ON series_scene_coordinates(series_id, scene_season, scene_episode);

-- Sonarr Cloud services.sonarr.tv/v1/scenemapping catalog.
CREATE TABLE sonarr_scene_mappings (
    id INTEGER PRIMARY KEY,
    tvdb_id INTEGER NOT NULL CHECK (typeof(tvdb_id)='integer' AND tvdb_id BETWEEN 1 AND 2147483647),
    title TEXT NOT NULL CHECK (typeof(title)='text' AND length(CAST(title AS BLOB)) BETWEEN 1 AND 512 AND instr(title,char(0))=0),
    normalized_title TEXT NOT NULL CHECK (typeof(normalized_title)='text' AND length(CAST(normalized_title AS BLOB)) BETWEEN 1 AND 512 AND instr(normalized_title,char(0))=0),
    search_term TEXT CHECK (search_term IS NULL OR (typeof(search_term)='text' AND length(CAST(search_term AS BLOB)) BETWEEN 1 AND 512 AND instr(search_term,char(0))=0)),
    season_number INTEGER CHECK (season_number IS NULL OR (typeof(season_number)='integer' AND season_number BETWEEN -1 AND 65535)),
    scene_season_number INTEGER CHECK (scene_season_number IS NULL OR (typeof(scene_season_number)='integer' AND scene_season_number BETWEEN -1 AND 65535)),
    scene_origin TEXT CHECK (scene_origin IS NULL OR (typeof(scene_origin)='text' AND length(CAST(scene_origin AS BLOB)) BETWEEN 1 AND 64 AND instr(scene_origin,char(0))=0)),
    filter_regex TEXT CHECK (filter_regex IS NULL OR (typeof(filter_regex)='text' AND length(CAST(filter_regex AS BLOB)) BETWEEN 1 AND 512 AND instr(filter_regex,char(0))=0)),
    comment TEXT CHECK (comment IS NULL OR (typeof(comment)='text' AND length(CAST(comment AS BLOB)) BETWEEN 1 AND 1024 AND instr(comment,char(0))=0))
) STRICT;
CREATE INDEX sonarr_scene_mappings_tvdb ON sonarr_scene_mappings(tvdb_id);
CREATE INDEX sonarr_scene_mappings_norm ON sonarr_scene_mappings(normalized_title);

-- Sonarr Cloud services.sonarr.tv/v1/dailyseries catalog.
CREATE TABLE daily_series_catalog (
    tvdb_id INTEGER PRIMARY KEY CHECK (typeof(tvdb_id)='integer' AND tvdb_id BETWEEN 1 AND 2147483647),
    updated_at INTEGER NOT NULL CHECK (typeof(updated_at)='integer' AND updated_at >= 0)
) STRICT;

-- Incremental movie/changed?since= tracking for scheduled movie refreshes.
ALTER TABLE library_refresh_schedules ADD COLUMN last_changed_sync_at INTEGER
    CHECK (last_changed_sync_at IS NULL OR (typeof(last_changed_sync_at)='integer' AND last_changed_sync_at >= 0));
ALTER TABLE library_refresh_schedules ADD COLUMN changed_ids_json TEXT
    CHECK (changed_ids_json IS NULL OR (typeof(changed_ids_json)='text'
           AND json_valid(changed_ids_json) AND json_type(changed_ids_json)='array'));
ALTER TABLE library_refresh_schedules ADD COLUMN changed_checked_at INTEGER
    CHECK (changed_checked_at IS NULL OR (typeof(changed_checked_at)='integer' AND changed_checked_at >= 0));

-- One movie pass can survive restarts. Index the bounded change feed once at
-- publication, before command claims, and clear its index on completion/cancel.
CREATE TABLE library_refresh_changed_movies (
    tmdb_id INTEGER PRIMARY KEY CHECK (tmdb_id BETWEEN 1 AND 2147483647)
) STRICT;
CREATE TRIGGER library_refresh_movie_filter AFTER UPDATE OF changed_ids_json ON library_refresh_schedules
WHEN NEW.media_type='movies' AND NEW.changed_ids_json IS NOT OLD.changed_ids_json
BEGIN
    DELETE FROM library_refresh_changed_movies;
    INSERT INTO library_refresh_changed_movies(tmdb_id)
        SELECT DISTINCT value FROM json_each(NEW.changed_ids_json);
END;
