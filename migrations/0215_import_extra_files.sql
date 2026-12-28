-- Import subtitles and other files beside a video. Off by default, as in Sonarr and Radarr.
ALTER TABLE import_policies ADD COLUMN import_extra_files INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(import_extra_files)='integer' AND import_extra_files IN (0,1));
-- Lower-case extensions without dots, separated by commas.
ALTER TABLE import_policies ADD COLUMN extra_file_extensions TEXT NOT NULL DEFAULT 'srt'
 CHECK(typeof(extra_file_extensions)='text' AND length(CAST(extra_file_extensions AS BLOB)) BETWEEN 1 AND 1024
  AND extra_file_extensions NOT GLOB '*[^a-z0-9,]*');
-- Snapshots applied before these settings existed did not decide them.
ALTER TABLE snapshot_imports ADD COLUMN extra_files_version INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(extra_files_version)='integer' AND extra_files_version IN (0,1));
