-- The video files a download client listed for the download that a scan imports, relative to the
-- scanned folder. Null when the folder belongs to the download alone, or a user started the scan.
ALTER TABLE downloaded_scan_commands ADD COLUMN client_files_json TEXT CHECK(client_files_json IS NULL OR
    (typeof(client_files_json)='text' AND length(CAST(client_files_json AS BLOB))<=1048576 AND json_valid(client_files_json) AND json_type(client_files_json)='array'));
-- The scan was started for a completed download, not by a user. It stops when imports are turned off.
ALTER TABLE downloaded_scan_commands ADD COLUMN automatic INTEGER NOT NULL DEFAULT 0
    CHECK(typeof(automatic)='integer' AND automatic IN (0,1));
-- The client's host and the path mapping that led to the scanned folder. The scan stops when the
-- mapping changes, or when a new one covers a path that had none.
ALTER TABLE downloaded_scan_commands ADD COLUMN mapping_json TEXT CHECK(mapping_json IS NULL OR
    (typeof(mapping_json)='text' AND length(CAST(mapping_json AS BLOB))<=1024 AND json_valid(mapping_json) AND json_type(mapping_json)='object'));
