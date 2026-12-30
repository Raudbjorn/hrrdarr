-- A V3 ClearBlocklist follows the native clear. The family check is the only
-- change; existing members keep their ids and order.
CREATE TABLE v3_command_batch_members_new (
    wire_id INTEGER NOT NULL REFERENCES v3_command_batches(wire_id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 1023),
    family TEXT NOT NULL CHECK(family IN ('search','rss','downloads','rename','scan','list','backup','collections','health','pass','release','blocklist')),
    command_id TEXT NOT NULL CHECK(length(command_id)=36),
    owned INTEGER NOT NULL CHECK(owned IN (0,1)),
    PRIMARY KEY(wire_id,position)
) STRICT, WITHOUT ROWID;
INSERT INTO v3_command_batch_members_new SELECT * FROM v3_command_batch_members;
DROP TABLE v3_command_batch_members;
ALTER TABLE v3_command_batch_members_new RENAME TO v3_command_batch_members;
