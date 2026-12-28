-- What a finished rescan found on disk but could not use: how many video files, and the first of
-- them with the reason. NULL on scans that finished before this was recorded.
ALTER TABLE rescan_commands ADD COLUMN files_unmatched INTEGER CHECK(files_unmatched IS NULL OR (typeof(files_unmatched)='integer' AND files_unmatched BETWEEN 0 AND 9007199254740991 AND status='succeeded'));
ALTER TABLE rescan_commands ADD COLUMN unmatched_files TEXT CHECK(unmatched_files IS NULL OR (json_valid(unmatched_files) AND json_type(unmatched_files)='array' AND files_unmatched IS NOT NULL));
