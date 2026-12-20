-- Preserve list and collection targets, snapshot mappings and refresh
-- identities even before a movie is added to the library. Only the owned
-- credits and alternate titles of an unreferenced catalog row cascade.
DELETE FROM movie_metadata WHERE id IN (
    SELECT d.id FROM maintenance_retired_movies r JOIN movie_metadata d ON d.id=r.metadata_id
    WHERE NOT EXISTS (SELECT 1 FROM movies WHERE metadata_id=d.id)
      AND NOT EXISTS (SELECT 1 FROM movie_collection_members WHERE metadata_id=d.id)
      AND NOT EXISTS (SELECT 1 FROM metadata_refresh_commands WHERE metadata_id=d.id)
      AND NOT EXISTS (SELECT 1 FROM snapshot_mappings WHERE destination_table='movie_metadata' AND destination_id=d.id)
      AND NOT EXISTS (SELECT 1 FROM movie_credits c JOIN snapshot_mappings m
            ON m.destination_table='movie_credits' AND m.destination_id=c.id WHERE c.metadata_id=d.id)
      AND NOT EXISTS (SELECT 1 FROM import_list_items i JOIN import_lists l ON i.list_id=l.id
            WHERE l.media_type='movies' AND (i.tmdb_id=d.tmdb_id OR i.imdb_id=d.imdb_id
              OR (i.tmdb_id IS NULL AND i.imdb_id IS NULL AND i.title=d.title COLLATE NOCASE
                  AND (i.year IS NULL OR i.year=d.year))))
      AND NOT EXISTS (SELECT 1 FROM collection_refresh_commands WHERE status IN ('queued','running','retry_wait'))
    ORDER BY r.metadata_id LIMIT ?
)
