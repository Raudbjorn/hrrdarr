-- A single pending receipt owns consent to skip the configured delay. This
-- survives preparation and restart without changing its RSS policy context.
ALTER TABLE rss_candidates ADD COLUMN queue_grab_requested INTEGER NOT NULL DEFAULT 0
    CHECK(queue_grab_requested IN (0,1));
