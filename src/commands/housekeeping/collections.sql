-- A policy, an imported collection or even a non-library member is
-- meaningful. Leave these to the collection service and its normal refresh.
SELECT c.id FROM movie_collections c
WHERE c.tmdb_id IS NOT NULL
  AND c.monitored=0 AND c.search_on_add=0 AND c.root_folder_id IS NULL
  AND c.quality_profile_id IS NULL AND c.minimum_availability IS NULL
  AND NOT EXISTS (SELECT 1 FROM movie_collection_members WHERE collection_id=c.id)
  AND NOT EXISTS (SELECT 1 FROM movie_collection_settings WHERE collection_id=c.id)
  AND NOT EXISTS (SELECT 1 FROM movie_collection_intents WHERE tmdb_id=c.tmdb_id AND (local_edit=1 OR removed=1))
  AND NOT EXISTS (SELECT 1 FROM collection_search_requests WHERE collection_id=c.id)
  AND NOT EXISTS (SELECT 1 FROM snapshot_mappings WHERE destination_table='movie_collections' AND destination_id=c.id)
  AND NOT EXISTS (SELECT 1 FROM collection_refresh_commands WHERE status IN ('queued','running','retry_wait'))
ORDER BY c.id LIMIT ?
