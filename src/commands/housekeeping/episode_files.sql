-- A detached row can still be the only recovery handle for a previous
-- import, rename or deletion. Retire only unclaimed database associations.
SELECT f.id FROM episode_files f
WHERE NOT EXISTS (SELECT 1 FROM episodes WHERE episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM snapshot_mappings WHERE destination_table='episode_files' AND destination_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM file_metadata fm JOIN snapshot_mappings m
        ON m.destination_table='file_metadata' AND m.destination_id=fm.id WHERE fm.episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM import_history WHERE episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM import_history_episodes WHERE episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM downloaded_scan_child_episodes WHERE expected_old_episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM scan_import_replacements WHERE old_episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports WHERE old_episode_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM upgrade_recycles WHERE media_type='tv' AND old_file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM file_deletions WHERE media_type='tv' AND file_id=f.id)
  AND NOT EXISTS (SELECT 1 FROM rename_items WHERE series_id=f.series_id AND
        (state='planned' OR (state='failed' AND error_code='rollback_incomplete')))
  AND NOT EXISTS (SELECT 1 FROM rename_command_targets t JOIN rename_commands r ON r.id=t.command_id
        WHERE t.series_id=f.series_id AND r.status IN ('queued','running','retry_wait'))
  AND NOT EXISTS (SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=f.series_id)
  AND NOT EXISTS (SELECT 1 FROM rescan_commands WHERE series_id=f.series_id AND status IN ('queued','running','retry_wait'))
  AND NOT EXISTS (SELECT 1 FROM operations o JOIN import_journal j ON j.operation_id=o.id
        WHERE j.phase!='complete' AND (o.source=f.path OR o.destination=f.path))
ORDER BY f.id LIMIT ?
