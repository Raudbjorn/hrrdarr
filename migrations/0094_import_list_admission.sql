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

-- Chunked search-on-add admission (issue #67). A capture of at most the shared 1024-command pool
-- is still admitted all-or-nothing. A larger capture is fixed once (`chunked_at`, the largest
-- monitored target ID `capture_max_target`, and the monitored count `targets_total`) and admitted
-- in whole-target chunks; each chunk commits its commands with the advanced `cursor_target` and
-- counters, so completed chunks are never admitted again after a crash, retry or pruned command
-- history. Rows admitted before this migration keep NULL capture fields and zero counters.
ALTER TABLE import_list_search_requests ADD COLUMN chunked_at INTEGER
 CHECK(chunked_at IS NULL OR (typeof(chunked_at)='integer' AND chunked_at>=0));
ALTER TABLE import_list_search_requests ADD COLUMN capture_max_target INTEGER
 CHECK(capture_max_target IS NULL OR (typeof(capture_max_target)='integer' AND capture_max_target>=1));
ALTER TABLE import_list_search_requests ADD COLUMN targets_total INTEGER
 CHECK(targets_total IS NULL OR (typeof(targets_total)='integer' AND targets_total>=0));
ALTER TABLE import_list_search_requests ADD COLUMN cursor_target INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(cursor_target)='integer' AND cursor_target>=0);
ALTER TABLE import_list_search_requests ADD COLUMN targets_admitted INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(targets_admitted)='integer' AND targets_admitted>=0);
ALTER TABLE import_list_search_requests ADD COLUMN commands_admitted INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(commands_admitted)='integer' AND commands_admitted>=0);
-- Progress only advances inside a fixed capture, and an admitted request is final.
CREATE TRIGGER import_list_search_requests_progress BEFORE UPDATE ON import_list_search_requests
WHEN NEW.addition_id IS NOT OLD.addition_id OR NEW.created_at IS NOT OLD.created_at
 OR (OLD.status='admitted' AND (NEW.status!='admitted' OR NEW.cursor_target!=OLD.cursor_target
  OR NEW.targets_admitted!=OLD.targets_admitted OR NEW.commands_admitted!=OLD.commands_admitted))
 OR NEW.cursor_target<OLD.cursor_target OR NEW.targets_admitted<OLD.targets_admitted
 OR NEW.commands_admitted<OLD.commands_admitted
 OR (OLD.chunked_at IS NOT NULL AND NEW.chunked_at IS NOT OLD.chunked_at)
 OR (OLD.capture_max_target IS NOT NULL AND NEW.capture_max_target IS NOT OLD.capture_max_target)
 OR (OLD.targets_total IS NOT NULL AND NEW.targets_total IS NOT OLD.targets_total)
 OR ((NEW.chunked_at IS NULL)!=(NEW.capture_max_target IS NULL))
 OR (NEW.chunked_at IS NULL AND NEW.cursor_target!=0)
 OR NEW.cursor_target>coalesce(NEW.capture_max_target,0)
BEGIN SELECT RAISE(ABORT,'import-list search progress only advances within its capture'); END;
