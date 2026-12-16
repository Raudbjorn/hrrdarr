-- Retain every issued ID. The target metadata may later be purged, so this
-- locator has no cascading foreign key and is revalidated before disclosure.
CREATE TABLE v3_wire_ids_next (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id BETWEEN 1 AND 2147483647),
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    resource TEXT NOT NULL CHECK(resource IN ('history','queue','blocklist','provider','command','alttitle')),
    identity_hash TEXT NOT NULL CHECK(length(identity_hash)=64 AND identity_hash NOT GLOB '*[^0-9a-f]*'),
    metadata_id INTEGER,
    CHECK((resource='alttitle' AND media_type='movies' AND typeof(metadata_id)='integer' AND metadata_id>0)
       OR (resource!='alttitle' AND metadata_id IS NULL)),
    UNIQUE(media_type,resource,identity_hash)
);
INSERT INTO v3_wire_ids_next(id,media_type,resource,identity_hash)
SELECT id,media_type,resource,identity_hash FROM v3_wire_ids;
DROP TABLE v3_wire_ids;
ALTER TABLE v3_wire_ids_next RENAME TO v3_wire_ids;
CREATE TRIGGER v3_wire_ids_no_edit BEFORE UPDATE ON v3_wire_ids
BEGIN SELECT RAISE(ABORT,'immutable V3 resource identifier'); END;
CREATE TRIGGER v3_wire_ids_no_remove BEFORE DELETE ON v3_wire_ids
BEGIN SELECT RAISE(ABORT,'retained V3 resource identifier'); END;
