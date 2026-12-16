-- Stable positive API identifiers for native opaque keys. Never reuse an ID
-- when a provider is removed, a queue item disappears, or history is pruned.
CREATE TABLE v3_wire_ids (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id BETWEEN 1 AND 2147483647),
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    resource TEXT NOT NULL CHECK(resource IN ('history','queue','blocklist','provider','command')),
    identity_hash TEXT NOT NULL CHECK(length(identity_hash)=64 AND identity_hash NOT GLOB '*[^0-9a-f]*'),
    UNIQUE(media_type,resource,identity_hash)
);
CREATE TRIGGER v3_wire_ids_no_edit BEFORE UPDATE ON v3_wire_ids
BEGIN SELECT RAISE(ABORT,'immutable V3 resource identifier'); END;
CREATE TRIGGER v3_wire_ids_no_remove BEFORE DELETE ON v3_wire_ids
BEGIN SELECT RAISE(ABORT,'retained V3 resource identifier'); END;
