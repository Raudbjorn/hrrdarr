-- Advance the normal worker's deadline, never postpone an earlier poll or create
-- a schedule. Admission still owns backoff, active-command and capacity checks.
CREATE TRIGGER refresh_after_grab AFTER UPDATE OF status ON rss_candidates
WHEN NEW.status='observed' AND OLD.status IS NOT 'observed'
BEGIN
    UPDATE download_refresh_schedules SET next_run_at=unixepoch()+5
    WHERE provider_id=NEW.client_id AND media_type=NEW.media_type
      AND enabled=1 AND next_run_at>unixepoch()+5;
END;

-- A manual import need not have a client receipt. Refresh enabled clients in
-- that domain, coalescing a batch of files into one deadline per schedule.
CREATE TRIGGER refresh_after_import AFTER INSERT ON import_history
BEGIN
    UPDATE download_refresh_schedules SET next_run_at=unixepoch()+5
    WHERE media_type=CASE NEW.media_type WHEN 'episode' THEN 'tv' ELSE 'movies' END
      AND enabled=1 AND next_run_at>unixepoch()+5;
END;

-- Preserve off (0) and explicit intervals, including existing 15-minute movie
-- schedules whose origin cannot be distinguished from a user's choice.
UPDATE rss_sync_defaults SET interval_seconds=600 WHERE interval_seconds BETWEEN 1 AND 599;
UPDATE rss_schedules SET interval_seconds=600, revision=min(revision+1,9007199254740991),
    next_run_at=min(next_run_at+600-interval_seconds,9007199254740991) WHERE interval_seconds<600;
