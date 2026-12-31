-- Listing-backed removal is distinct from both a user request and a category change.
ALTER TABLE client_controls ADD COLUMN cleanup INTEGER NOT NULL DEFAULT 0 CHECK(cleanup=0 OR (cleanup=1 AND automatic=0 AND action IN ('remove_keep','remove_delete')));
