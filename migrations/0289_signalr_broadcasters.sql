-- Expand live change capture to all 20 upstream SignalR broadcasters per domain.
ALTER TABLE live_changes ADD COLUMN resource_key TEXT;
CREATE INDEX v3_command_batch_members_command ON v3_command_batch_members(command_id);

-- Tags
CREATE TRIGGER live_tags_insert AFTER INSERT ON tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'tag','updated',NEW.id);
END;
CREATE TRIGGER live_tags_update AFTER UPDATE ON tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'tag','updated',NEW.id);
END;
CREATE TRIGGER live_tags_delete AFTER DELETE ON tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'tag','deleted',OLD.id);
END;

-- Quality definitions
CREATE TRIGGER live_quality_definitions_insert AFTER INSERT ON quality_definitions
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'qualitydefinition','updated',NEW.quality_id);
END;
CREATE TRIGGER live_quality_definitions_update AFTER UPDATE ON quality_definitions
WHEN OLD.title IS NOT NEW.title OR OLD.min_size IS NOT NEW.min_size
  OR OLD.max_size IS NOT NEW.max_size OR OLD.preferred_size IS NOT NEW.preferred_size
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'qualitydefinition','updated',NEW.quality_id);
END;
CREATE TRIGGER live_quality_definitions_delete AFTER DELETE ON quality_definitions
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'qualitydefinition','deleted',OLD.quality_id);
END;

-- Root folders
CREATE TRIGGER live_root_folders_insert AFTER INSERT ON root_folders
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'rootfolder','updated',NEW.id);
END;
CREATE TRIGGER live_root_folders_update AFTER UPDATE ON root_folders
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'rootfolder','updated',NEW.id);
END;
CREATE TRIGGER live_root_folders_delete AFTER DELETE ON root_folders
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'rootfolder','deleted',OLD.id);
END;

-- Indexers and download clients (scoped strictly via provider_scopes)
CREATE TRIGGER live_providers_update AFTER UPDATE ON providers
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT s.media_type,CASE i.kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',NEW.id
 FROM provider_scopes s JOIN provider_implementations i ON i.implementation=NEW.implementation
 WHERE s.provider_id=NEW.id;
END;
CREATE TRIGGER live_provider_scopes_insert AFTER INSERT ON provider_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT NEW.media_type,CASE kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',NEW.provider_id
 FROM provider_implementations WHERE implementation=NEW.implementation;
END;
CREATE TRIGGER live_provider_scopes_update AFTER UPDATE ON provider_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT NEW.media_type,CASE kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',NEW.provider_id
 FROM provider_implementations WHERE implementation=NEW.implementation;
END;
CREATE TRIGGER live_provider_scopes_delete AFTER DELETE ON provider_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT OLD.media_type,CASE kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'deleted',OLD.provider_id
 FROM provider_implementations WHERE implementation=OLD.implementation;
END;
CREATE TRIGGER live_provider_scope_tags_insert AFTER INSERT ON provider_scope_tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'indexer','updated',NEW.provider_id);
END;
CREATE TRIGGER live_provider_scope_tags_delete AFTER DELETE ON provider_scope_tags
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'indexer','updated',OLD.provider_id);
END;
CREATE TRIGGER live_download_client_tags_insert AFTER INSERT ON download_client_tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'downloadclient','updated',NEW.provider_id);
END;
CREATE TRIGGER live_download_client_tags_delete AFTER DELETE ON download_client_tags
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'downloadclient','updated',OLD.provider_id);
END;
CREATE TRIGGER live_transport_preferences_insert AFTER INSERT ON transport_preferences
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT NEW.media_type,CASE i.kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',NEW.provider_id
 FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation
 WHERE p.id=NEW.provider_id;
END;
CREATE TRIGGER live_transport_preferences_update AFTER UPDATE ON transport_preferences
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT NEW.media_type,CASE i.kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',NEW.provider_id
 FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation
 WHERE p.id=NEW.provider_id;
END;
CREATE TRIGGER live_transport_preferences_delete AFTER DELETE ON transport_preferences
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT OLD.media_type,CASE i.kind WHEN 'download_client' THEN 'downloadclient' ELSE 'indexer' END,'updated',OLD.provider_id
 FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation
 WHERE p.id=OLD.provider_id;
END;
CREATE TRIGGER live_download_scope_options_insert AFTER INSERT ON download_scope_options
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'downloadclient','updated',NEW.provider_id);
END;
CREATE TRIGGER live_download_scope_options_update AFTER UPDATE ON download_scope_options
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'downloadclient','updated',NEW.provider_id);
END;
CREATE TRIGGER live_download_scope_options_delete AFTER DELETE ON download_scope_options
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'downloadclient','updated',OLD.provider_id);
END;
CREATE TRIGGER live_indexer_release_options_insert AFTER INSERT ON indexer_release_options
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'indexer','updated',NEW.provider_id);
END;
CREATE TRIGGER live_indexer_release_options_update AFTER UPDATE ON indexer_release_options
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'indexer','updated',NEW.provider_id);
END;
CREATE TRIGGER live_indexer_release_options_delete AFTER DELETE ON indexer_release_options
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'indexer','updated',OLD.provider_id);
END;
CREATE TRIGGER live_indexer_seed_criteria_insert AFTER INSERT ON indexer_seed_criteria
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'indexer','updated',NEW.provider_id);
END;
CREATE TRIGGER live_indexer_seed_criteria_update AFTER UPDATE ON indexer_seed_criteria
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'indexer','updated',NEW.provider_id);
END;
CREATE TRIGGER live_indexer_seed_criteria_delete AFTER DELETE ON indexer_seed_criteria
WHEN EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'indexer','updated',OLD.provider_id);
END;

-- Import lists
CREATE TRIGGER live_import_lists_insert AFTER INSERT ON import_lists
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'importlist','updated',NEW.id);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_import_lists_update AFTER UPDATE ON import_lists
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'importlist','updated',NEW.id);
END;
CREATE TRIGGER live_import_lists_task_update AFTER UPDATE ON import_lists
WHEN OLD.enabled IS NOT NEW.enabled OR OLD.interval_minutes IS NOT NEW.interval_minutes
  OR OLD.last_sync_at IS NOT NEW.last_sync_at OR OLD.last_error IS NOT NEW.last_error
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_import_lists_delete AFTER DELETE ON import_lists
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'importlist','deleted',OLD.id);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_import_list_tags_insert AFTER INSERT ON import_list_tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'importlist','updated',NEW.list_id);
END;
CREATE TRIGGER live_import_list_tags_delete AFTER DELETE ON import_list_tags
WHEN EXISTS(SELECT 1 FROM import_lists WHERE id=OLD.list_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'importlist','updated',OLD.list_id);
END;

-- Notifications (scoped strictly via notification_scopes)
CREATE TRIGGER live_notifications_update AFTER UPDATE ON notifications
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT s.media_type,'notification','updated',NEW.id
 FROM notification_scopes s WHERE s.notification_id=NEW.id;
END;
CREATE TRIGGER live_notification_scopes_insert AFTER INSERT ON notification_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'notification','updated',NEW.notification_id);
END;
CREATE TRIGGER live_notification_scopes_update AFTER UPDATE ON notification_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'notification','updated',NEW.notification_id);
END;
CREATE TRIGGER live_notification_scopes_delete AFTER DELETE ON notification_scopes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'notification','deleted',OLD.notification_id);
END;
CREATE TRIGGER live_notification_tags_insert AFTER INSERT ON notification_tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'notification','updated',NEW.notification_id);
END;
CREATE TRIGGER live_notification_tags_delete AFTER DELETE ON notification_tags
WHEN EXISTS(SELECT 1 FROM notification_scopes WHERE notification_id=OLD.notification_id AND media_type=OLD.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'notification','updated',OLD.notification_id);
END;

-- Metadata consumers
CREATE TRIGGER live_metadata_consumers_insert AFTER INSERT ON metadata_consumers
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'metadata','updated',NEW.implementation);
END;
CREATE TRIGGER live_metadata_consumers_update AFTER UPDATE ON metadata_consumers
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'metadata','updated',NEW.implementation);
END;
CREATE TRIGGER live_metadata_consumers_delete AFTER DELETE ON metadata_consumers
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(OLD.media_type,'metadata','deleted',OLD.implementation);
END;

-- Radarr collections (Movie domain only)
CREATE TRIGGER live_movie_collections_insert AFTER INSERT ON movie_collections
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.id);
END;
CREATE TRIGGER live_movie_collections_update AFTER UPDATE ON movie_collections
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.id);
END;
CREATE TRIGGER live_movie_collections_delete AFTER DELETE ON movie_collections
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','deleted',OLD.id);
END;
CREATE TRIGGER live_movie_collection_settings_insert AFTER INSERT ON movie_collection_settings
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.collection_id);
END;
CREATE TRIGGER live_movie_collection_settings_update AFTER UPDATE ON movie_collection_settings
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.collection_id);
END;
CREATE TRIGGER live_movie_collection_tags_insert AFTER INSERT ON movie_collection_tags
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.collection_id);
END;
CREATE TRIGGER live_movie_collection_tags_delete AFTER DELETE ON movie_collection_tags
WHEN EXISTS(SELECT 1 FROM movie_collections WHERE id=OLD.collection_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',OLD.collection_id);
END;
CREATE TRIGGER live_movie_collection_members_insert AFTER INSERT ON movie_collection_members
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.collection_id);
END;
CREATE TRIGGER live_movie_collection_members_update AFTER UPDATE ON movie_collection_members
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',NEW.collection_id);
END;
CREATE TRIGGER live_movie_collection_members_delete AFTER DELETE ON movie_collection_members
WHEN EXISTS(SELECT 1 FROM movie_collections WHERE id=OLD.collection_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','collection','updated',OLD.collection_id);
END;
CREATE TRIGGER live_movies_collection_insert AFTER INSERT ON movies
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',collection_id
 FROM movie_collection_members WHERE metadata_id=NEW.metadata_id;
END;
CREATE TRIGGER live_movies_collection_update AFTER UPDATE OF metadata_id ON movies
WHEN OLD.metadata_id IS NOT NEW.metadata_id
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',collection_id
 FROM movie_collection_members WHERE metadata_id IN (OLD.metadata_id,NEW.metadata_id);
END;
CREATE TRIGGER live_movies_collection_delete AFTER DELETE ON movies
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',collection_id
 FROM movie_collection_members WHERE metadata_id=OLD.metadata_id;
END;
CREATE TRIGGER live_movie_import_exclusions_collection_insert AFTER INSERT ON movie_import_exclusions
WHEN NEW.excluded=1
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE d.tmdb_id=NEW.tmdb_id;
END;
CREATE TRIGGER live_movie_import_exclusions_collection_update AFTER UPDATE OF excluded ON movie_import_exclusions
WHEN OLD.excluded IS NOT NEW.excluded
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE d.tmdb_id=NEW.tmdb_id;
END;
CREATE TRIGGER live_movie_import_exclusions_collection_delete AFTER DELETE ON movie_import_exclusions
WHEN OLD.excluded=1
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE d.tmdb_id=OLD.tmdb_id;
END;
CREATE TRIGGER live_import_list_exclusions_collection_insert AFTER INSERT ON import_list_exclusions
WHEN NEW.media_type='movies'
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE d.tmdb_id=NEW.external_id;
END;
CREATE TRIGGER live_import_list_exclusions_collection_update AFTER UPDATE ON import_list_exclusions
WHEN (OLD.media_type='movies' OR NEW.media_type='movies')
  AND (OLD.external_id IS NOT NEW.external_id OR OLD.media_type IS NOT NEW.media_type)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE (OLD.media_type='movies' AND d.tmdb_id=OLD.external_id)
    OR (NEW.media_type='movies' AND d.tmdb_id=NEW.external_id);
END;
CREATE TRIGGER live_import_list_exclusions_collection_delete AFTER DELETE ON import_list_exclusions
WHEN OLD.media_type='movies'
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',m.collection_id
 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE d.tmdb_id=OLD.external_id;
END;
CREATE TRIGGER live_movie_metadata_collection_update AFTER UPDATE ON movie_metadata
WHEN OLD.title IS NOT NEW.title OR OLD.status IS NOT NEW.status
  OR OLD.year IS NOT NEW.year OR OLD.tmdb_id IS NOT NEW.tmdb_id
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT DISTINCT 'movies','collection','updated',collection_id
 FROM movie_collection_members WHERE metadata_id=NEW.id;
END;

-- Additional queue mutation sources (fanned out to queue, queue/details, queue/status in signalr.rs)
CREATE TRIGGER live_queue_choices_insert AFTER INSERT ON queue_choices
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_queue_choices_update AFTER UPDATE ON queue_choices
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_queue_choices_delete AFTER DELETE ON queue_choices
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_queue_removals_insert AFTER INSERT ON queue_removals
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_queue_removals_update AFTER UPDATE ON queue_removals
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_queue_removals_delete AFTER DELETE ON queue_removals
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_download_processing_insert AFTER INSERT ON download_processing
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'queue','sync',NULL FROM rss_candidates WHERE id=NEW.candidate_id;
END;
CREATE TRIGGER live_download_processing_update AFTER UPDATE ON download_processing
WHEN OLD.status IS NOT NEW.status OR OLD.error_code IS NOT NEW.error_code
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'queue','sync',NULL FROM rss_candidates WHERE id=NEW.candidate_id;
END;
CREATE TRIGGER live_download_processing_delete AFTER DELETE ON download_processing
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'queue','sync',NULL FROM rss_candidates WHERE id=OLD.candidate_id;
END;
CREATE TRIGGER live_rss_candidates_queue_insert AFTER INSERT ON rss_candidates
WHEN NEW.status IN ('pending','prepared','submitting','reconciling','observed')
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_rss_candidates_queue_update AFTER UPDATE ON rss_candidates
WHEN OLD.status IS NOT NEW.status OR OLD.observed_hash IS NOT NEW.observed_hash
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_rss_candidates_queue_delete AFTER DELETE ON rss_candidates
WHEN OLD.status IN ('pending','prepared','submitting','reconciling','observed')
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_download_failures_insert AFTER INSERT ON download_failures
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'queue','sync',NULL FROM rss_candidates WHERE id=NEW.candidate_id;
END;
CREATE TRIGGER live_download_failures_delete AFTER DELETE ON download_failures
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'queue','sync',NULL FROM rss_candidates WHERE id=OLD.candidate_id;
END;

-- Commands and scheduled system tasks
CREATE TRIGGER live_v3_command_batches_insert AFTER INSERT ON v3_command_batches
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'command','updated',NEW.wire_id);
END;
CREATE TRIGGER live_v3_refresh_members_insert AFTER INSERT ON v3_refresh_members
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'command','updated',NEW.wire_id FROM v3_wire_ids WHERE id=NEW.wire_id;
END;
CREATE TRIGGER live_v3_refresh_members_update AFTER UPDATE OF status ON v3_refresh_members
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'command','updated',NEW.wire_id FROM v3_wire_ids WHERE id=NEW.wire_id;
END;
CREATE TRIGGER live_metadata_refresh_commands_insert AFTER INSERT ON metadata_refresh_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'command','updated','metadata_refresh:'||NEW.id);
END;
CREATE TRIGGER live_metadata_refresh_commands_update AFTER UPDATE OF status ON metadata_refresh_commands
WHEN OLD.status IS NOT NEW.status AND NOT EXISTS(SELECT 1 FROM v3_refresh_members WHERE command_id=NEW.id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'command','updated','metadata_refresh:'||NEW.id);
END;
CREATE TRIGGER live_rescan_commands_insert AFTER INSERT ON rescan_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'command','updated','rescan:'||NEW.id);
END;
CREATE TRIGGER live_rescan_commands_update AFTER UPDATE OF status ON rescan_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES(NEW.media_type,'command','updated','rescan:'||NEW.id);
END;
CREATE TRIGGER live_tv_search_groups_insert AFTER INSERT ON tv_search_groups
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES('tv','command','updated','tv-search:'||NEW.id);
END;
CREATE TRIGGER live_tv_search_members_update AFTER UPDATE OF status ON tv_search_members
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_key) VALUES('tv','command','updated','tv-search:'||NEW.group_id);
END;
CREATE TRIGGER live_commands_insert AFTER INSERT ON commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_commands_update AFTER UPDATE OF status ON commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_rss_commands_insert AFTER INSERT ON rss_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_rss_commands_update AFTER UPDATE OF status ON rss_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_search_commands_update AFTER UPDATE OF status ON search_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_key)
 SELECT 'tv','command','updated','tv-search:'||group_id
 FROM tv_search_members WHERE command_id=NEW.id;
END;
CREATE TRIGGER live_rename_commands_update AFTER UPDATE OF status ON rename_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_downloaded_scan_commands_update AFTER UPDATE OF status ON downloaded_scan_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_blocklist_clear_commands_update AFTER UPDATE OF status ON blocklist_clear_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_quality_reset_commands_update AFTER UPDATE OF status ON quality_reset_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_manual_import_commands_update AFTER UPDATE OF status ON manual_import_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_series_file_delete_commands_update AFTER UPDATE OF status ON series_file_delete_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
END;
CREATE TRIGGER live_recycle_bin_cleanup_commands_insert AFTER INSERT ON recycle_bin_cleanup_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_recycle_bin_cleanup_commands_update AFTER UPDATE OF status ON recycle_bin_cleanup_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_import_list_runs_insert AFTER INSERT ON import_list_runs
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_import_list_runs_update AFTER UPDATE OF status ON import_list_runs
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_backup_commands_insert AFTER INSERT ON backup_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_backup_commands_update AFTER UPDATE OF status ON backup_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_health_commands_insert AFTER INSERT ON health_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_health_commands_update AFTER UPDATE OF status ON health_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_collection_refresh_commands_insert AFTER INSERT ON collection_refresh_commands
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','system/task','sync',NULL);
END;
CREATE TRIGGER live_collection_refresh_commands_update AFTER UPDATE OF status ON collection_refresh_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','system/task','sync',NULL);
END;
CREATE TRIGGER live_release_check_runs_insert AFTER INSERT ON release_check_runs
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_release_check_runs_update AFTER UPDATE OF status ON release_check_runs
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_system_task_passes_insert AFTER INSERT ON system_task_passes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(CASE WHEN NEW.task='metadata-tv' OR NEW.task GLOB 'scene-*' THEN 'tv' WHEN NEW.task='metadata-movies' THEN 'movies' ELSE 'system' END,'system/task','sync',NULL);
END;
CREATE TRIGGER live_system_task_passes_update AFTER UPDATE OF status ON system_task_passes
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.command_id=NEW.id;
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(CASE WHEN NEW.task='metadata-tv' OR NEW.task GLOB 'scene-*' THEN 'tv' WHEN NEW.task='metadata-movies' THEN 'movies' ELSE 'system' END,'system/task','sync',NULL);
END;
CREATE TRIGGER live_diagnostic_commands_update AFTER UPDATE OF status ON diagnostic_commands
WHEN OLD.status IS NOT NEW.status
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batches b
 WHERE json_extract(b.body_json,'$.__diagnosticMember[0]')=NEW.id;
END;
CREATE TRIGGER live_library_moves_update AFTER UPDATE OF phase ON library_moves
WHEN OLD.phase IS NOT NEW.phase
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT b.media_type,'command','updated',b.wire_id
 FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
 WHERE m.family='move' AND m.command_id=NEW.batch_id;
END;

-- Schedule tables for system/task
CREATE TRIGGER live_maintenance_schedules_insert AFTER INSERT ON maintenance_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_maintenance_schedules_update AFTER UPDATE ON maintenance_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_library_refresh_schedules_insert AFTER INSERT ON library_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_library_refresh_schedules_update AFTER UPDATE ON library_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_scene_refresh_schedules_insert AFTER INSERT ON scene_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','system/task','sync',NULL);
END;
CREATE TRIGGER live_scene_refresh_schedules_update AFTER UPDATE ON scene_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','system/task','sync',NULL);
END;
CREATE TRIGGER live_rss_schedules_insert AFTER INSERT ON rss_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_rss_schedules_update AFTER UPDATE ON rss_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_rss_schedules_delete AFTER DELETE ON rss_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_download_refresh_schedules_insert AFTER INSERT ON download_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_download_refresh_schedules_update AFTER UPDATE ON download_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_download_refresh_schedules_delete AFTER DELETE ON download_refresh_schedules
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_backup_settings_task_update AFTER UPDATE ON backup_settings
WHEN OLD.interval_days IS NOT NEW.interval_days OR OLD.next_backup_at IS NOT NEW.next_backup_at
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_health_lifecycle_task_update AFTER UPDATE ON health_lifecycle
WHEN OLD.next_scheduled_at IS NOT NEW.next_scheduled_at OR OLD.last_batch_completed_at IS NOT NEW.last_batch_completed_at
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('system','system/task','sync',NULL);
END;
CREATE TRIGGER live_recycle_bin_settings_insert AFTER INSERT ON recycle_bin_settings
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;
CREATE TRIGGER live_recycle_bin_settings_update AFTER UPDATE ON recycle_bin_settings
WHEN OLD.path IS NOT NEW.path OR OLD.cleanup_days IS NOT NEW.cleanup_days OR OLD.next_cleanup_at IS NOT NEW.next_cleanup_at
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'system/task','sync',NULL);
END;

-- Calendar and Wanted metadata/policy changes
CREATE TRIGGER live_movie_metadata_schedule_update AFTER UPDATE ON movie_metadata
WHEN (OLD.in_cinemas IS NOT NEW.in_cinemas OR OLD.digital_release IS NOT NEW.digital_release
   OR OLD.physical_release IS NOT NEW.physical_release OR OLD.status IS NOT NEW.status
   OR OLD.title IS NOT NEW.title)
  AND EXISTS(SELECT 1 FROM movies WHERE metadata_id=NEW.id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','calendar','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','wanted/missing','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_library_settings_wanted_insert AFTER INSERT ON library_settings
WHEN NEW.quality_profile_id IS NOT NULL
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/missing','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_library_settings_wanted_update AFTER UPDATE ON library_settings
WHEN OLD.quality_profile_id IS NOT NEW.quality_profile_id
  OR OLD.minimum_availability IS NOT NEW.minimum_availability
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/missing','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_policies_cutoff_insert AFTER INSERT ON quality_profile_policies
WHEN EXISTS(SELECT 1 FROM library_settings WHERE media_type=NEW.media_type AND quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_policies_cutoff_update AFTER UPDATE ON quality_profile_policies
WHEN (OLD.upgrade_allowed IS NOT NEW.upgrade_allowed OR OLD.cutoff_quality_id IS NOT NEW.cutoff_quality_id
   OR OLD.cutoff_group_id IS NOT NEW.cutoff_group_id)
  AND EXISTS(SELECT 1 FROM library_settings WHERE media_type=NEW.media_type AND quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_policies_cutoff_delete AFTER DELETE ON quality_profile_policies
WHEN EXISTS(SELECT 1 FROM library_settings WHERE media_type=OLD.media_type AND quality_profile_id=OLD.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_items_cutoff_insert AFTER INSERT ON quality_profile_items
WHEN EXISTS(SELECT 1 FROM library_settings WHERE media_type=NEW.media_type AND quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_items_cutoff_update AFTER UPDATE ON quality_profile_items
WHEN (OLD.position IS NOT NEW.position OR OLD.allowed IS NOT NEW.allowed OR OLD.group_id IS NOT NEW.group_id)
  AND EXISTS(SELECT 1 FROM library_settings WHERE media_type=NEW.media_type AND quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_items_cutoff_delete AFTER DELETE ON quality_profile_items
WHEN EXISTS(SELECT 1 FROM library_settings WHERE media_type=OLD.media_type AND quality_profile_id=OLD.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'wanted/cutoff','sync',NULL);
END;
CREATE TRIGGER live_quality_profile_groups_cutoff_insert AFTER INSERT ON quality_profile_groups
WHEN EXISTS(SELECT 1 FROM library_settings WHERE quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'wanted/cutoff','sync',NULL FROM quality_profiles WHERE id=NEW.profile_id;
END;
CREATE TRIGGER live_quality_profile_groups_cutoff_update AFTER UPDATE ON quality_profile_groups
WHEN (OLD.position IS NOT NEW.position OR OLD.allowed IS NOT NEW.allowed)
  AND EXISTS(SELECT 1 FROM library_settings WHERE quality_profile_id=NEW.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'wanted/cutoff','sync',NULL FROM quality_profiles WHERE id=NEW.profile_id;
END;
CREATE TRIGGER live_quality_profile_groups_cutoff_delete AFTER DELETE ON quality_profile_groups
WHEN EXISTS(SELECT 1 FROM library_settings WHERE quality_profile_id=OLD.profile_id)
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 SELECT media_type,'wanted/cutoff','sync',NULL FROM quality_profiles WHERE id=OLD.profile_id;
END;
CREATE TRIGGER live_series_monitored_update AFTER UPDATE OF monitored ON series
WHEN OLD.monitored IS NOT NEW.monitored
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','calendar','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','wanted/missing','sync',NULL);
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','wanted/cutoff','sync',NULL);
END;

-- File metadata edits (quality, language, release group, etc.) update episodefile/moviefile and wanted/cutoff
CREATE TRIGGER live_file_metadata_insert AFTER INSERT ON file_metadata
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
END;
CREATE TRIGGER live_file_metadata_update AFTER UPDATE ON file_metadata
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
END;
CREATE TRIGGER live_file_metadata_delete AFTER DELETE ON file_metadata
WHEN (OLD.media_type='tv' AND EXISTS(SELECT 1 FROM episode_files WHERE id=OLD.episode_file_id))
  OR (OLD.media_type='movies' AND EXISTS(SELECT 1 FROM movie_files WHERE id=OLD.movie_file_id))
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id)
 VALUES(OLD.media_type,CASE OLD.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(OLD.episode_file_id,OLD.movie_file_id));
END;
