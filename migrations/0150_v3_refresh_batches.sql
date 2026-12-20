-- A batch has one public command ID. The native worker still owns each refresh.
CREATE TABLE v3_refresh_members (
    wire_id INTEGER NOT NULL REFERENCES v3_wire_ids(id),
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 199),
    owner_id INTEGER NOT NULL CHECK(owner_id BETWEEN 1 AND 2147483647),
    command_id TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    completed_at INTEGER,
    status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','retry_wait','succeeded','failed','cancelled')),
    error_code TEXT,
    PRIMARY KEY(wire_id,position),
    UNIQUE(wire_id,owner_id)
) STRICT;

CREATE TRIGGER v3_refresh_member_admit BEFORE INSERT ON v3_refresh_members
WHEN NEW.status!='queued' OR NOT EXISTS (
    SELECT 1 FROM metadata_refresh_commands c JOIN v3_wire_ids i ON i.media_type=c.media_type
    WHERE i.id=NEW.wire_id AND i.resource='command' AND c.id=NEW.command_id
      AND c.status='queued' AND c.priority=0 AND c.created_at=NEW.created_at
      AND coalesce(c.series_id,c.movie_id)=NEW.owner_id
)
BEGIN SELECT RAISE(ABORT,'invalid refresh batch member'); END;

-- Native terminal history may be pruned one child at a time. Keep the original
-- body and outcomes until the last native command leaves retention.
CREATE TRIGGER v3_refresh_member_status AFTER UPDATE OF status ON metadata_refresh_commands
BEGIN
    UPDATE v3_refresh_members SET status=NEW.status,started_at=NEW.started_at,
        completed_at=NEW.completed_at,error_code=NEW.error_code WHERE command_id=NEW.id;
END;
CREATE TRIGGER v3_refresh_member_removed AFTER DELETE ON metadata_refresh_commands
BEGIN
    DELETE FROM v3_refresh_members
    WHERE wire_id=(SELECT wire_id FROM v3_refresh_members WHERE command_id=OLD.id)
      AND NOT EXISTS(SELECT 1 FROM v3_refresh_members m JOIN metadata_refresh_commands c ON c.id=m.command_id
                     WHERE m.wire_id=v3_refresh_members.wire_id);
END;
