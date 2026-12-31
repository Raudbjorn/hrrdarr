ALTER TABLE import_policies ADD COLUMN unmonitor_deleted_files INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(unmonitor_deleted_files)='integer' AND unmonitor_deleted_files IN (0,1));
