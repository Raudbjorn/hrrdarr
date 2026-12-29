-- A folder scan is refused when another download holds one of its titles. The refusal rolls the
-- inventory back, so this keeps which download it was. The row goes with the scan or the receipt.
CREATE TABLE downloaded_scan_holders(
 command_id TEXT PRIMARY KEY NOT NULL REFERENCES downloaded_scan_commands(id) ON DELETE CASCADE,
 candidate_id TEXT NOT NULL REFERENCES rss_candidates(id) ON DELETE CASCADE
);
CREATE INDEX downloaded_scan_holder_receipts ON downloaded_scan_holders(candidate_id);
