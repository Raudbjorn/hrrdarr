-- The singleton owns the five-minute dispatch clock. The existing import_list_runs
-- rows own network work, retries, lease recovery and each list's actual outcome.
CREATE TABLE import_list_schedule (
    id INTEGER PRIMARY KEY CHECK(id=1),
    next_run_at INTEGER NOT NULL CHECK(next_run_at BETWEEN 0 AND 9007199254740991)
) STRICT;
INSERT INTO import_list_schedule(id,next_run_at) VALUES(1,0);

-- A dispatch and its children commit together. This receipt only reports
-- admission. A child can still be processing when the next cycle becomes due.
CREATE TABLE import_list_cycles (
    id TEXT PRIMARY KEY CHECK(length(id)=36),
    origin TEXT NOT NULL CHECK(origin IN ('scheduled','manual')),
    priority INTEGER GENERATED ALWAYS AS (origin='manual') STORED,
    status TEXT NOT NULL DEFAULT 'succeeded' CHECK(status='succeeded'),
    started_at INTEGER NOT NULL CHECK(started_at BETWEEN 0 AND 9007199254740991),
    completed_at INTEGER NOT NULL CHECK(completed_at BETWEEN 0 AND 9007199254740991),
    progress INTEGER NOT NULL DEFAULT 100 CHECK(progress=100),
    queued INTEGER NOT NULL CHECK(queued BETWEEN 0 AND 64),
    skipped INTEGER NOT NULL CHECK(skipped BETWEEN 0 AND 64 AND skipped+queued<=64),
    detail TEXT GENERATED ALWAYS AS (printf('%d queued, %d skipped',queued,skipped)) STORED
) STRICT;
CREATE TRIGGER import_list_cycle_retention AFTER INSERT ON import_list_cycles
BEGIN
    DELETE FROM import_list_cycles WHERE rowid IN (
        SELECT rowid FROM import_list_cycles ORDER BY rowid DESC LIMIT -1 OFFSET 128
    );
END;
