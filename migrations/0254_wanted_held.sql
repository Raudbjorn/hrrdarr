-- Wanted searches leave out titles that a download already holds. Older receipts did not count them.
ALTER TABLE wanted_search_receipts ADD COLUMN skipped_held INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(skipped_held)='integer' AND skipped_held BETWEEN 0 AND 4294967295);
