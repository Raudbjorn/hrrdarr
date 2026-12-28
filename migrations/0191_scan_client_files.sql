-- The video files a download client listed for the download that a scan imports, relative to the
-- scanned folder. Null when the folder belongs to the download alone, or a user started the scan.
ALTER TABLE downloaded_scan_commands ADD COLUMN client_files_json TEXT CHECK(client_files_json IS NULL OR
    (typeof(client_files_json)='text' AND length(CAST(client_files_json AS BLOB))<=1048576 AND json_valid(client_files_json) AND json_type(client_files_json)='array'));
