-- Manual diagnostic only. One active timer across both libraries and a short
-- receipt history. Accept future stored names so an older worker can skip them.
CREATE TABLE diagnostic_commands (
    id TEXT PRIMARY KEY CHECK(length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-'
        AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32
        AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
    name TEXT NOT NULL CHECK(length(CAST(name AS BLOB)) BETWEEN 1 AND 128),
    priority INTEGER NOT NULL CHECK(priority IN (0,1)),
    status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','succeeded','failed','cancelled')),
    created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
    started_at INTEGER CHECK(started_at BETWEEN 0 AND 9007199254740991),
    due_at INTEGER CHECK(due_at BETWEEN 0 AND 9007199254740991),
    completed_at INTEGER CHECK(completed_at BETWEEN 0 AND 9007199254740991),
    progress INTEGER NOT NULL DEFAULT 0 CHECK(progress BETWEEN 0 AND 100),
    CHECK((status IN ('queued','running')) = (completed_at IS NULL)),
    CHECK((status='succeeded') = (progress=100)),
    CHECK(status!='queued' OR started_at IS NULL),
    CHECK(status NOT IN ('running','succeeded') OR started_at IS NOT NULL),
    CHECK(started_at IS NOT NULL OR progress=0),
    CHECK((started_at IS NULL) = (due_at IS NULL)),
    CHECK(due_at=started_at+4)
) STRICT;
CREATE UNIQUE INDEX diagnostic_active ON diagnostic_commands((1)) WHERE completed_at IS NULL;
CREATE TRIGGER diagnostic_admit BEFORE INSERT ON diagnostic_commands
WHEN NEW.status!='queued'
BEGIN SELECT RAISE(ABORT,'diagnostics must be queued'); END;
CREATE TRIGGER diagnostic_transition BEFORE UPDATE ON diagnostic_commands
BEGIN
    SELECT CASE WHEN NEW.id!=OLD.id OR NEW.name!=OLD.name OR NEW.priority!=OLD.priority
        OR NEW.created_at!=OLD.created_at OR (OLD.started_at IS NOT NULL AND NEW.started_at IS NOT OLD.started_at)
        THEN RAISE(ABORT,'diagnostic identity is immutable') END;
    SELECT CASE WHEN OLD.completed_at IS NOT NULL OR NEW.status='queued' OR NEW.progress<OLD.progress
        OR (OLD.status='queued' AND NEW.status='succeeded')
        THEN RAISE(ABORT,'invalid diagnostic transition') END;
END;
CREATE TRIGGER diagnostic_delete_active BEFORE DELETE ON diagnostic_commands
WHEN OLD.completed_at IS NULL
BEGIN SELECT RAISE(ABORT,'active diagnostics cannot be deleted'); END;
CREATE TRIGGER diagnostic_retention AFTER UPDATE OF completed_at ON diagnostic_commands
WHEN NEW.completed_at IS NOT NULL
BEGIN
    -- Preserve the just-completed receipt even after a clock adjustment.
    DELETE FROM diagnostic_commands WHERE rowid IN (
        SELECT rowid FROM diagnostic_commands WHERE completed_at IS NOT NULL AND id!=NEW.id
        ORDER BY rowid DESC LIMIT -1 OFFSET 127
    );
END;
