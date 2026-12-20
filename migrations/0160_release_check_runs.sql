-- Only a fresh in-process verification may supply an installable manifest.
-- A restart retains the deadline and sanitized task receipts, never an offer.
CREATE TABLE release_check_runs (
    id TEXT PRIMARY KEY CHECK(length(id)=36),
    status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','succeeded','failed')),
    priority INTEGER NOT NULL CHECK(priority IN (0,1)),
    started_at INTEGER NOT NULL,
    completed_at INTEGER,
    next_run_at INTEGER,
    detail TEXT NOT NULL DEFAULT 'Checking the signed release.' CHECK(length(detail)<=256),
    CHECK((status='running')=(completed_at IS NULL))
) STRICT;
CREATE UNIQUE INDEX release_check_active ON release_check_runs((1)) WHERE completed_at IS NULL;
CREATE TRIGGER release_check_retention AFTER UPDATE OF completed_at ON release_check_runs
WHEN NEW.completed_at IS NOT NULL
BEGIN
    DELETE FROM release_check_runs WHERE rowid IN (
        SELECT rowid FROM release_check_runs WHERE completed_at IS NOT NULL AND id<>NEW.id
        ORDER BY rowid DESC LIMIT -1 OFFSET 31
    );
END;
