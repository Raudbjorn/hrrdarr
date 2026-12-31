-- Keep the final grab decision alongside the receipt's size and comparison facts.
ALTER TABLE rss_candidates ADD COLUMN release_quality_id INTEGER;
ALTER TABLE rss_candidates ADD COLUMN release_published_at TEXT;
