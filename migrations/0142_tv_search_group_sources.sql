-- A group keeps the configured automatic-search indexers it could not use, with the
-- reason, so a degraded admission stays visible after the request that produced it.
ALTER TABLE tv_search_groups ADD COLUMN skipped_json TEXT NOT NULL DEFAULT '[]';
