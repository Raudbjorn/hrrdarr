-- SQLite may reuse the largest INTEGER PRIMARY KEY after deletion. One high-water
-- mark per resource also covers cascades and native writes outside the V3 router.
CREATE TABLE retired_resource_ids (
    resource TEXT PRIMARY KEY NOT NULL,
    high_water INTEGER NOT NULL CHECK(typeof(high_water) = 'integer' AND high_water > 0)
);
-- Older imports can retain references to deleted rows. Bound the provenance
-- lookup for each new identity, including imports of large episode catalogs.
CREATE INDEX snapshot_resource_ids ON snapshot_mappings(destination_table, destination_id);

CREATE TRIGGER retire_series_id AFTER DELETE ON series WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('series', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_episodes_id AFTER DELETE ON episodes WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('episodes', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_episode_files_id AFTER DELETE ON episode_files WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('episode_files', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_movie_metadata_id AFTER DELETE ON movie_metadata WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('movie_metadata', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_movies_id AFTER DELETE ON movies WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('movies', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_movie_files_id AFTER DELETE ON movie_files WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('movie_files', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_movie_credits_id AFTER DELETE ON movie_credits WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('movie_credits', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_movie_collections_id AFTER DELETE ON movie_collections WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('movie_collections', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_custom_formats_id AFTER DELETE ON custom_formats WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('custom_formats', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_quality_profiles_id AFTER DELETE ON quality_profiles WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('quality_profiles', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_release_profiles_id AFTER DELETE ON release_profiles WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('release_profiles', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;

CREATE TRIGGER retire_delay_profiles_id AFTER DELETE ON delay_profiles WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('delay_profiles', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;
