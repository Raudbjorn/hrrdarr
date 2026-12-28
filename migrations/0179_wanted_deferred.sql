-- Older receipts were all-or-nothing. Preserve the original batch size on replay.
ALTER TABLE wanted_search_receipts ADD COLUMN deferred INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(deferred)='integer' AND deferred BETWEEN 0 AND 4294967295);
