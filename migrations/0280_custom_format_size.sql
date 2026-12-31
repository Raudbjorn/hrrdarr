-- TRaSH definitions can exceed the historical 64 KiB JSON bound. The
-- earlier migration already widened the condition count; this migration
-- widens the stored byte bound without losing profile scores or retirement.
PRAGMA legacy_alter_table=ON;
CREATE TABLE custom_formats_next (
 id INTEGER PRIMARY KEY,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 name TEXT NOT NULL CHECK(typeof(name)='text' AND length(trim(name)) BETWEEN 1 AND 100 AND instr(name,char(0))=0),
 include_when_renaming INTEGER NOT NULL CHECK(typeof(include_when_renaming)='integer' AND include_when_renaming IN (0,1)),
 specification_version INTEGER NOT NULL DEFAULT 1 CHECK(specification_version=1),
 specifications_json TEXT NOT NULL CHECK(typeof(specifications_json)='text' AND length(CAST(specifications_json AS BLOB))<=1048576 AND json_valid(specifications_json) AND json_type(specifications_json)='array' AND json_array_length(specifications_json) BETWEEN 1 AND 512),
 UNIQUE(id,media_type),
 UNIQUE(media_type,name)
);
INSERT INTO custom_formats_next SELECT * FROM custom_formats;
ALTER TABLE custom_formats RENAME TO custom_formats_previous;
ALTER TABLE custom_formats_next RENAME TO custom_formats;
DROP TABLE custom_formats_previous;
PRAGMA legacy_alter_table=OFF;
CREATE TRIGGER retire_custom_formats_id AFTER DELETE ON custom_formats WHEN OLD.id > 0 BEGIN
    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('custom_formats', OLD.id)
    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;
