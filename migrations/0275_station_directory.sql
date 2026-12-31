ALTER TABLE download_scope_options ADD COLUMN station_directory TEXT
 CHECK(station_directory IS NULL OR (implementation='usenetdownloadstation' AND length(station_directory) BETWEEN 1 AND 1024));
