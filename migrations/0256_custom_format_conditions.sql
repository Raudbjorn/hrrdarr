-- Published formats list one condition per release group. The largest have a few hundred, so the
-- limit grows from 64 to 512. Dropping the old table removes its scores, so they move with it.
CREATE TABLE custom_formats_next (
 id INTEGER PRIMARY KEY,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 name TEXT NOT NULL CHECK(typeof(name)='text' AND length(trim(name)) BETWEEN 1 AND 100 AND instr(name,char(0))=0),
 include_when_renaming INTEGER NOT NULL CHECK(typeof(include_when_renaming)='integer' AND include_when_renaming IN (0,1)),
 specification_version INTEGER NOT NULL DEFAULT 1 CHECK(specification_version=1),
 specifications_json TEXT NOT NULL CHECK(typeof(specifications_json)='text' AND length(CAST(specifications_json AS BLOB))<=65536 AND json_valid(specifications_json) AND json_type(specifications_json)='array' AND json_array_length(specifications_json) BETWEEN 1 AND 512),
 UNIQUE(id,media_type),
 UNIQUE(media_type,name)
);
INSERT INTO custom_formats_next SELECT id,media_type,name,include_when_renaming,specification_version,specifications_json FROM custom_formats;
CREATE TABLE custom_format_scores_moved (profile_id INTEGER NOT NULL,format_id INTEGER NOT NULL,media_type TEXT NOT NULL,score INTEGER NOT NULL);
INSERT INTO custom_format_scores_moved SELECT profile_id,format_id,media_type,score FROM quality_profile_format_scores;
DROP TABLE quality_profile_format_scores;
DROP TABLE custom_formats;
ALTER TABLE custom_formats_next RENAME TO custom_formats;
CREATE TABLE quality_profile_format_scores (
 profile_id INTEGER NOT NULL,
 format_id INTEGER NOT NULL,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 score INTEGER NOT NULL CHECK(typeof(score)='integer' AND score BETWEEN -2147483648 AND 2147483647),
 PRIMARY KEY(profile_id,format_id),
 FOREIGN KEY(profile_id,media_type) REFERENCES quality_profiles(id,media_type) ON DELETE CASCADE,
 FOREIGN KEY(format_id,media_type) REFERENCES custom_formats(id,media_type) ON DELETE CASCADE
);
INSERT INTO quality_profile_format_scores SELECT profile_id,format_id,media_type,score FROM custom_format_scores_moved;
DROP TABLE custom_format_scores_moved;
CREATE INDEX custom_format_profile_scores ON quality_profile_format_scores(format_id,media_type);
CREATE TRIGGER retire_custom_formats_id AFTER DELETE ON custom_formats WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('custom_formats', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;
