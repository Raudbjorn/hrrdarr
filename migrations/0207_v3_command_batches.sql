-- One V3 command can start several native commands, or find nothing to do. The native rows keep
-- their own state and history; this only remembers which of them answer for a V3 command ID.
CREATE TABLE v3_command_batches (
    wire_id INTEGER PRIMARY KEY REFERENCES v3_wire_ids(id),
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    body_json TEXT NOT NULL CHECK(length(CAST(body_json AS BLOB))<=16384 AND json_valid(body_json) AND json_type(body_json)='object'),
    message TEXT CHECK(message IS NULL OR length(CAST(message AS BLOB)) BETWEEN 1 AND 512),
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX v3_command_batches_age ON v3_command_batches(created_at);
CREATE TRIGGER v3_command_batch_scope BEFORE INSERT ON v3_command_batches
WHEN NOT EXISTS (SELECT 1 FROM v3_wire_ids WHERE id=NEW.wire_id AND media_type=NEW.media_type AND resource='command')
BEGIN SELECT RAISE(ABORT,'invalid command batch identity'); END;

-- `owned` is 0 for a native command that was already active and is only being followed.
CREATE TABLE v3_command_batch_members (
    wire_id INTEGER NOT NULL REFERENCES v3_command_batches(wire_id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 1023),
    family TEXT NOT NULL CHECK(family IN ('search','rss','downloads','rename','scan','list','backup','collections','health','pass','release')),
    command_id TEXT NOT NULL CHECK(length(command_id)=36),
    owned INTEGER NOT NULL CHECK(owned IN (0,1)),
    PRIMARY KEY(wire_id,position)
) STRICT, WITHOUT ROWID;
