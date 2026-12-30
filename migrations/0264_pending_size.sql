-- Queue reads must not open the sealed release payload. Older sizes remain unknown.
ALTER TABLE rss_candidates ADD COLUMN size_bytes INTEGER
 CHECK(size_bytes IS NULL OR (typeof(size_bytes)='integer' AND size_bytes>=0));
