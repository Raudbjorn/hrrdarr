-- Housekeeping full coverage and expanded Sonarr/Radarr snapshot import schema.

-- Allow original_file_path on TV episode files and persist release_hash on file_metadata.
CREATE TABLE file_metadata_next (
    id INTEGER PRIMARY KEY,
    media_type TEXT NOT NULL CHECK (media_type IN ('tv','movies')),
    episode_file_id INTEGER UNIQUE REFERENCES episode_files(id) ON DELETE RESTRICT,
    movie_file_id INTEGER UNIQUE REFERENCES movie_files(id) ON DELETE RESTRICT,
    quality_id INTEGER,
    revision_json TEXT CHECK (revision_json IS NULL OR (json_valid(revision_json) AND json_type(revision_json)='object')),
    languages_json TEXT CHECK (languages_json IS NULL OR (json_valid(languages_json) AND json_type(languages_json)='array' AND json_array_length(languages_json)<=64)),
    media_info_json TEXT CHECK (media_info_json IS NULL OR (length(CAST(media_info_json AS BLOB))<=65536 AND json_valid(media_info_json) AND json_type(media_info_json)='object')),
    size INTEGER CHECK (size>=0),
    date_added TEXT,
    season_number INTEGER CHECK (season_number>=0),
    original_file_path TEXT,
    release_group TEXT,
    indexer_flags INTEGER CHECK (indexer_flags>=0 AND indexer_flags<=CASE media_type WHEN 'tv' THEN 511 ELSE 4095 END),
    release_type INTEGER CHECK (release_type BETWEEN 0 AND 3),
    original_release_title TEXT CHECK(original_release_title IS NULL OR (typeof(original_release_title)='text' AND length(CAST(original_release_title AS BLOB)) BETWEEN 1 AND 4096 AND instr(original_release_title,char(0))=0)),
    scene_name TEXT CHECK(scene_name IS NULL OR (typeof(scene_name)='text' AND length(CAST(scene_name AS BLOB)) BETWEEN 1 AND 4096 AND instr(scene_name,char(0))=0)),
    release_hash TEXT CHECK(release_hash IS NULL OR (typeof(release_hash)='text' AND length(CAST(release_hash AS BLOB)) BETWEEN 1 AND 64 AND instr(release_hash,char(0))=0)),
    CHECK ((media_type='tv' AND episode_file_id IS NOT NULL AND movie_file_id IS NULL) OR
           (media_type='movies' AND movie_file_id IS NOT NULL AND episode_file_id IS NULL AND season_number IS NULL AND release_type IS NULL)),
    FOREIGN KEY(media_type,quality_id) REFERENCES quality_definitions(media_type,quality_id)
);
INSERT INTO file_metadata_next(
    id,media_type,episode_file_id,movie_file_id,quality_id,revision_json,languages_json,
    media_info_json,size,date_added,season_number,original_file_path,release_group,
    indexer_flags,release_type,original_release_title,scene_name
)
SELECT
    id,media_type,episode_file_id,movie_file_id,quality_id,revision_json,languages_json,
    media_info_json,size,date_added,season_number,original_file_path,release_group,
    indexer_flags,release_type,original_release_title,scene_name
FROM file_metadata;
DROP TABLE file_metadata;
ALTER TABLE file_metadata_next RENAME TO file_metadata;
CREATE TRIGGER notification_quality_unlink AFTER DELETE ON file_metadata
WHEN OLD.quality_id IS NOT NULL
BEGIN
 INSERT OR REPLACE INTO notification_unlinked_quality(episode_file_id,movie_file_id,facts)
 SELECT OLD.episode_file_id,OLD.movie_file_id,
        json_object('quality',name,'qualityVersion',json_extract(OLD.revision_json,'$.version'))
 FROM quality_definitions WHERE media_type=OLD.media_type AND quality_id=OLD.quality_id;
END;
CREATE TRIGGER notification_quality_replaced AFTER INSERT ON file_metadata
BEGIN
 DELETE FROM notification_unlinked_quality
 WHERE episode_file_id=NEW.episode_file_id OR movie_file_id=NEW.movie_file_id;
END;
CREATE TRIGGER live_file_metadata_insert AFTER INSERT ON file_metadata
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
END;
CREATE TRIGGER live_file_metadata_update AFTER UPDATE ON file_metadata
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
END;
CREATE TRIGGER live_file_metadata_delete AFTER DELETE ON file_metadata
WHEN (OLD.media_type='tv' AND EXISTS(SELECT 1 FROM episode_files WHERE id=OLD.episode_file_id))
  OR (OLD.media_type='movies' AND EXISTS(SELECT 1 FROM movie_files WHERE id=OLD.movie_file_id))
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(OLD.media_type,CASE OLD.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(OLD.episode_file_id,OLD.movie_file_id));
END;

-- Rich Series columns and clean_title support for Housekeeping recomputation.
ALTER TABLE series ADD COLUMN clean_title TEXT
 CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0));
ALTER TABLE series ADD COLUMN sort_title TEXT
 CHECK(sort_title IS NULL OR (typeof(sort_title)='text' AND length(CAST(sort_title AS BLOB))<=1024 AND instr(sort_title,char(0))=0));
ALTER TABLE series ADD COLUMN title_slug TEXT
 CHECK(title_slug IS NULL OR (typeof(title_slug)='text' AND length(CAST(title_slug AS BLOB))<=1024 AND instr(title_slug,char(0))=0));
ALTER TABLE series ADD COLUMN tv_rage_id INTEGER
 CHECK(tv_rage_id IS NULL OR (typeof(tv_rage_id)='integer' AND tv_rage_id BETWEEN 1 AND 9007199254740991));
ALTER TABLE series ADD COLUMN air_time TEXT
 CHECK(air_time IS NULL OR (typeof(air_time)='text' AND length(CAST(air_time AS BLOB)) BETWEEN 1 AND 32 AND instr(air_time,char(0))=0));
ALTER TABLE series ADD COLUMN last_info_sync TEXT
 CHECK(last_info_sync IS NULL OR (typeof(last_info_sync)='text' AND length(CAST(last_info_sync AS BLOB)) BETWEEN 19 AND 29));
ALTER TABLE series ADD COLUMN ratings_votes INTEGER
 CHECK(ratings_votes IS NULL OR (typeof(ratings_votes)='integer' AND ratings_votes >= 0));
ALTER TABLE series ADD COLUMN images_json TEXT
 CHECK(images_json IS NULL OR (length(CAST(images_json AS BLOB))<=65536 AND json_valid(images_json) AND json_type(images_json)='array' AND json_array_length(images_json)<=32));

-- Rich MovieMetadata columns and clean_title support.
ALTER TABLE movie_metadata ADD COLUMN clean_title TEXT
 CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN sort_title TEXT
 CHECK(sort_title IS NULL OR (typeof(sort_title)='text' AND length(CAST(sort_title AS BLOB))<=1024 AND instr(sort_title,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN website TEXT
 CHECK(website IS NULL OR (typeof(website)='text' AND length(CAST(website AS BLOB)) BETWEEN 1 AND 2048 AND instr(website,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN youtube_trailer_id TEXT
 CHECK(youtube_trailer_id IS NULL OR (typeof(youtube_trailer_id)='text' AND length(CAST(youtube_trailer_id AS BLOB)) BETWEEN 1 AND 128 AND instr(youtube_trailer_id,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN popularity REAL
 CHECK(popularity IS NULL OR (typeof(popularity)='real' AND popularity >= 0));
ALTER TABLE movie_metadata ADD COLUMN last_info_sync TEXT
 CHECK(last_info_sync IS NULL OR (typeof(last_info_sync)='text' AND length(CAST(last_info_sync AS BLOB)) BETWEEN 19 AND 29));
ALTER TABLE movie_metadata ADD COLUMN images_json TEXT
 CHECK(images_json IS NULL OR (length(CAST(images_json AS BLOB))<=65536 AND json_valid(images_json) AND json_type(images_json)='array' AND json_array_length(images_json)<=32));

-- Clean-title and alternative-title provenance columns.
ALTER TABLE movie_collections ADD COLUMN clean_title TEXT
 CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0));
ALTER TABLE movie_alternative_titles ADD COLUMN clean_title TEXT
 CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0));
ALTER TABLE movie_alternative_titles ADD COLUMN source_type INTEGER
 CHECK(source_type IS NULL OR (typeof(source_type)='integer' AND source_type BETWEEN 0 AND 10));
ALTER TABLE movie_alternative_titles ADD COLUMN source_id INTEGER
 CHECK(source_id IS NULL OR (typeof(source_id)='integer' AND source_id >= 0));

-- Snapshot provenance version for expanded entity adapters.
ALTER TABLE snapshot_imports ADD COLUMN extended_snapshot_version INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(extended_snapshot_version)='integer' AND extended_snapshot_version IN (0,1));

-- Translations for TV series and Movie metadata.
CREATE TABLE series_translations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    language_id INTEGER NOT NULL CHECK(typeof(language_id)='integer' AND language_id BETWEEN 0 AND 256),
    title TEXT CHECK(title IS NULL OR (typeof(title)='text' AND length(CAST(title AS BLOB))<=1024 AND instr(title,char(0))=0)),
    clean_title TEXT CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0)),
    overview TEXT CHECK(overview IS NULL OR (typeof(overview)='text' AND length(CAST(overview AS BLOB))<=65536 AND instr(overview,char(0))=0)),
    UNIQUE(series_id, language_id)
) STRICT;

CREATE TABLE movie_translations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    metadata_id INTEGER NOT NULL REFERENCES movie_metadata(id) ON DELETE CASCADE,
    language_id INTEGER NOT NULL CHECK(typeof(language_id)='integer' AND language_id BETWEEN 0 AND 256),
    title TEXT CHECK(title IS NULL OR (typeof(title)='text' AND length(CAST(title AS BLOB))<=1024 AND instr(title,char(0))=0)),
    clean_title TEXT CHECK(clean_title IS NULL OR (typeof(clean_title)='text' AND length(CAST(clean_title AS BLOB))<=1024 AND instr(clean_title,char(0))=0)),
    overview TEXT CHECK(overview IS NULL OR (typeof(overview)='text' AND length(CAST(overview AS BLOB))<=65536 AND instr(overview,char(0))=0)),
    UNIQUE(metadata_id, language_id)
) STRICT;

-- DB-tracked subtitle, extra, and imported metadata sidecar files.
CREATE TABLE subtitle_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    series_id INTEGER REFERENCES series(id) ON DELETE CASCADE,
    episode_file_id INTEGER REFERENCES episode_files(id) ON DELETE SET NULL,
    movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
    movie_file_id INTEGER REFERENCES movie_files(id) ON DELETE SET NULL,
    season_number INTEGER CHECK(season_number IS NULL OR season_number >= 0),
    relative_path TEXT NOT NULL CHECK(length(CAST(relative_path AS BLOB)) BETWEEN 1 AND 4096 AND instr(relative_path,char(0))=0),
    extension TEXT NOT NULL CHECK(length(CAST(extension AS BLOB)) BETWEEN 1 AND 64 AND instr(extension,char(0))=0),
    language_id INTEGER CHECK(language_id IS NULL OR language_id BETWEEN 0 AND 256),
    language_tags_json TEXT CHECK(language_tags_json IS NULL OR (length(CAST(language_tags_json AS BLOB))<=4096 AND json_valid(language_tags_json) AND json_type(language_tags_json)='array')),
    title TEXT CHECK(title IS NULL OR (length(CAST(title AS BLOB))<=1024 AND instr(title,char(0))=0)),
    added TEXT CHECK(added IS NULL OR length(added) BETWEEN 19 AND 29),
    last_updated TEXT CHECK(last_updated IS NULL OR length(last_updated) BETWEEN 19 AND 29),
    CHECK((media_type='tv' AND series_id IS NOT NULL AND movie_id IS NULL AND movie_file_id IS NULL)
       OR (media_type='movies' AND movie_id IS NOT NULL AND series_id IS NULL AND episode_file_id IS NULL AND season_number IS NULL))
) STRICT;
CREATE UNIQUE INDEX subtitle_files_tv_path ON subtitle_files(series_id, relative_path) WHERE media_type='tv';
CREATE UNIQUE INDEX subtitle_files_movie_path ON subtitle_files(movie_id, relative_path) WHERE media_type='movies';

CREATE TABLE other_extra_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    series_id INTEGER REFERENCES series(id) ON DELETE CASCADE,
    episode_file_id INTEGER REFERENCES episode_files(id) ON DELETE SET NULL,
    movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
    movie_file_id INTEGER REFERENCES movie_files(id) ON DELETE SET NULL,
    season_number INTEGER CHECK(season_number IS NULL OR season_number >= 0),
    relative_path TEXT NOT NULL CHECK(length(CAST(relative_path AS BLOB)) BETWEEN 1 AND 4096 AND instr(relative_path,char(0))=0),
    extension TEXT NOT NULL CHECK(length(CAST(extension AS BLOB)) BETWEEN 1 AND 64 AND instr(extension,char(0))=0),
    added TEXT CHECK(added IS NULL OR length(added) BETWEEN 19 AND 29),
    last_updated TEXT CHECK(last_updated IS NULL OR length(last_updated) BETWEEN 19 AND 29),
    CHECK((media_type='tv' AND series_id IS NOT NULL AND movie_id IS NULL AND movie_file_id IS NULL)
       OR (media_type='movies' AND movie_id IS NOT NULL AND series_id IS NULL AND episode_file_id IS NULL AND season_number IS NULL))
) STRICT;
CREATE UNIQUE INDEX other_extra_files_tv_path ON other_extra_files(series_id, relative_path) WHERE media_type='tv';
CREATE UNIQUE INDEX other_extra_files_movie_path ON other_extra_files(movie_id, relative_path) WHERE media_type='movies';

CREATE TABLE imported_metadata_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    series_id INTEGER REFERENCES series(id) ON DELETE CASCADE,
    episode_file_id INTEGER REFERENCES episode_files(id) ON DELETE SET NULL,
    movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
    movie_file_id INTEGER REFERENCES movie_files(id) ON DELETE SET NULL,
    season_number INTEGER CHECK(season_number IS NULL OR season_number >= 0),
    consumer TEXT NOT NULL CHECK(length(CAST(consumer AS BLOB)) BETWEEN 1 AND 128 AND instr(consumer,char(0))=0),
    file_type INTEGER NOT NULL CHECK(file_type BETWEEN 0 AND 16),
    relative_path TEXT NOT NULL CHECK(length(CAST(relative_path AS BLOB)) BETWEEN 1 AND 4096 AND instr(relative_path,char(0))=0),
    extension TEXT NOT NULL CHECK(length(CAST(extension AS BLOB)) BETWEEN 1 AND 64 AND instr(extension,char(0))=0),
    hash TEXT CHECK(hash IS NULL OR (length(CAST(hash AS BLOB)) BETWEEN 1 AND 128 AND instr(hash,char(0))=0)),
    added TEXT CHECK(added IS NULL OR length(added) BETWEEN 19 AND 29),
    last_updated TEXT CHECK(last_updated IS NULL OR length(last_updated) BETWEEN 19 AND 29),
    CHECK((media_type='tv' AND series_id IS NOT NULL AND movie_id IS NULL AND movie_file_id IS NULL)
       OR (media_type='movies' AND movie_id IS NOT NULL AND series_id IS NULL AND episode_file_id IS NULL AND season_number IS NULL))
) STRICT;
CREATE UNIQUE INDEX imported_metadata_files_tv_path ON imported_metadata_files(series_id, consumer, relative_path) WHERE media_type='tv';
CREATE UNIQUE INDEX imported_metadata_files_movie_path ON imported_metadata_files(movie_id, consumer, relative_path) WHERE media_type='movies';

-- Scene mappings catalog imported from Sonarr snapshots.
CREATE TABLE scene_mappings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 512 AND instr(title,char(0))=0),
    parse_term TEXT NOT NULL CHECK(length(CAST(parse_term AS BLOB)) BETWEEN 1 AND 512 AND instr(parse_term,char(0))=0),
    search_term TEXT NOT NULL CHECK(length(CAST(search_term AS BLOB)) BETWEEN 1 AND 512 AND instr(search_term,char(0))=0),
    tvdb_id INTEGER CHECK(tvdb_id IS NULL OR tvdb_id > 0),
    season_number INTEGER CHECK(season_number IS NULL OR season_number >= -1),
    scene_season_number INTEGER CHECK(scene_season_number IS NULL OR scene_season_number >= -1),
    filter_regex TEXT CHECK(filter_regex IS NULL OR (length(CAST(filter_regex AS BLOB))<=1024 AND instr(filter_regex,char(0))=0)),
    comment TEXT CHECK(comment IS NULL OR (length(CAST(comment AS BLOB))<=1024 AND instr(comment,char(0))=0)),
    mapping_type TEXT CHECK(mapping_type IS NULL OR (length(CAST(mapping_type AS BLOB))<=128 AND instr(mapping_type,char(0))=0))
) STRICT;
CREATE UNIQUE INDEX scene_mappings_identity
 ON scene_mappings(parse_term, search_term, COALESCE(tvdb_id, 0), COALESCE(season_number, -99), COALESCE(scene_season_number, -99));

-- Imported pending releases and download history (housekeeping sweeps orphaned rows).
CREATE TABLE pending_releases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    application TEXT CHECK(application IS NULL OR application IN ('sonarr','radarr')),
    fingerprint TEXT CHECK(fingerprint IS NULL OR (length(fingerprint)=64 AND fingerprint NOT GLOB '*[^0-9a-f]*')),
    source_id INTEGER CHECK(source_id IS NULL OR source_id > 0),
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    series_id INTEGER,
    movie_id INTEGER,
    title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 1024 AND instr(title,char(0))=0),
    added TEXT NOT NULL CHECK(length(added) BETWEEN 19 AND 29),
    reason INTEGER NOT NULL DEFAULT 0 CHECK(reason BETWEEN 0 AND 16),
    release_json TEXT NOT NULL CHECK(length(CAST(release_json AS BLOB))<=65536 AND json_valid(release_json)),
    parsed_info_json TEXT CHECK(parsed_info_json IS NULL OR (length(CAST(parsed_info_json AS BLOB))<=65536 AND json_valid(parsed_info_json))),
    additional_info_json TEXT CHECK(additional_info_json IS NULL OR (length(CAST(additional_info_json AS BLOB))<=65536 AND json_valid(additional_info_json))),
    CHECK((media_type='tv' AND series_id IS NOT NULL AND movie_id IS NULL)
       OR (media_type='movies' AND movie_id IS NOT NULL AND series_id IS NULL))
) STRICT;
CREATE UNIQUE INDEX pending_releases_snapshot_identity
 ON pending_releases(application, fingerprint, source_id) WHERE application IS NOT NULL;

CREATE TABLE download_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    application TEXT CHECK(application IS NULL OR application IN ('sonarr','radarr')),
    fingerprint TEXT CHECK(fingerprint IS NULL OR (length(fingerprint)=64 AND fingerprint NOT GLOB '*[^0-9a-f]*')),
    source_id INTEGER CHECK(source_id IS NULL OR source_id > 0),
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    event_type INTEGER NOT NULL CHECK(event_type BETWEEN 0 AND 16),
    series_id INTEGER,
    movie_id INTEGER,
    download_id TEXT NOT NULL CHECK(length(CAST(download_id AS BLOB)) BETWEEN 1 AND 256 AND instr(download_id,char(0))=0),
    source_title TEXT NOT NULL CHECK(length(CAST(source_title AS BLOB)) BETWEEN 1 AND 1024 AND instr(source_title,char(0))=0),
    occurred_at TEXT NOT NULL CHECK(length(occurred_at) BETWEEN 19 AND 29),
    protocol INTEGER CHECK(protocol IS NULL OR protocol BETWEEN 0 AND 2),
    indexer_id INTEGER CHECK(indexer_id IS NULL OR indexer_id >= 0),
    download_client_id INTEGER CHECK(download_client_id IS NULL OR download_client_id >= 0),
    release_json TEXT CHECK(release_json IS NULL OR (length(CAST(release_json AS BLOB))<=65536 AND json_valid(release_json))),
    data_json TEXT CHECK(data_json IS NULL OR (length(CAST(data_json AS BLOB))<=65536 AND json_valid(data_json))),
    CHECK((media_type='tv' AND series_id IS NOT NULL AND movie_id IS NULL)
       OR (media_type='movies' AND movie_id IS NOT NULL AND series_id IS NULL))
) STRICT;
CREATE UNIQUE INDEX download_history_snapshot_identity
 ON download_history(application, fingerprint, source_id) WHERE application IS NOT NULL;

-- Persisted keyset cursors for bounded housekeeping scans across batches and passes.
CREATE TABLE housekeeping_cursors (
    scope TEXT PRIMARY KEY CHECK(length(CAST(scope AS BLOB)) BETWEEN 1 AND 64 AND instr(scope,char(0))=0),
    last_id INTEGER NOT NULL DEFAULT 0 CHECK(last_id >= 0)
) STRICT;
