-- Replace the constrained column in place so list membership and credentials survive.
ALTER TABLE import_lists RENAME COLUMN monitor TO previous_monitor;
ALTER TABLE import_lists ADD COLUMN monitor TEXT NOT NULL DEFAULT 'all' CHECK(monitor IN ('all','none') OR (media_type='tv' AND monitor IN ('first_season','last_season','future','recent','missing','existing','pilot','monitor_specials','unmonitor_specials')) OR (media_type='movies' AND monitor='movie_and_collection'));
UPDATE import_lists SET monitor=previous_monitor;
ALTER TABLE import_lists DROP COLUMN previous_monitor;
ALTER TABLE import_lists ADD COLUMN monitor_new_items TEXT CHECK(monitor_new_items IS NULL OR (media_type='tv' AND monitor_new_items IN ('all','none')));
UPDATE import_lists SET monitor_new_items='all' WHERE media_type='tv';
