-- The recurring import-list clock. Only scheduled runs advance it, so a targeted
-- (manual) sync of one list neither delays nor brings forward its next poll.
-- Existing lists keep their current due time.
ALTER TABLE import_lists ADD COLUMN scheduled_sync_at INTEGER
    CHECK(scheduled_sync_at IS NULL OR typeof(scheduled_sync_at)='integer');
UPDATE import_lists SET scheduled_sync_at=last_sync_at;
