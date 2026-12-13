-- Import-list run recovery bound (issue #70).
-- `interruptions` counts consecutive reclaims of a `running` run whose lease expired (the claiming
-- process stopped mid-pass) since the run last made persisted progress: its snapshot recorded, an
-- item settled or a pass completed. Ordinary 25-item continuations re-queue the run and are never
-- reclaimed, and caught fetch failures use `attempts`, so neither consumes this budget. When the
-- count reaches the engine's bound the run fails with error_code 'interrupted'; its snapshot, item
-- states and provenance stay, and an explicit resume re-queues the same run with the count reset.
ALTER TABLE import_list_runs ADD COLUMN interruptions INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(interruptions)='integer' AND interruptions BETWEEN 0 AND 64);
CREATE TRIGGER import_list_runs_interruptions BEFORE UPDATE OF interruptions ON import_list_runs
WHEN NEW.interruptions NOT IN (0,OLD.interruptions,OLD.interruptions+1)
BEGIN SELECT RAISE(ABORT,'import list run interruptions advance by one or reset'); END;
