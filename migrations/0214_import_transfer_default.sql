-- Automatic imports hardlink torrents and move Usenet downloads unless told otherwise.
ALTER TABLE import_policies ADD COLUMN use_hardlinks INTEGER NOT NULL DEFAULT 1
 CHECK(typeof(use_hardlinks)='integer' AND use_hardlinks IN (0,1));
-- A client's own choice. Null follows the default. The older mode column is no longer read.
ALTER TABLE download_processing_policies ADD COLUMN mode_override TEXT
 CHECK(mode_override IS NULL OR mode_override IN ('copy','hardlink','move'));
-- Keep what someone saved. The application creates a row at revision 1 with copy and no import
-- choice. A later revision can be a saved copy or only a provider edit. A Usenet client then keeps
-- copy, because a move would remove files that someone may have chosen to keep.
-- Revisions stay, so that queued imports keep their authority.
DROP TRIGGER processing_policy_update;
UPDATE download_processing_policies SET mode_override=mode WHERE enabled_override IS NOT NULL OR mode='hardlink'
 OR (revision>1 AND (SELECT i.protocol FROM providers v JOIN provider_implementations i ON i.implementation=v.implementation WHERE v.id=provider_id)='usenet');
CREATE TRIGGER processing_policy_update BEFORE UPDATE ON download_processing_policies BEGIN
 SELECT CASE WHEN NEW.provider_id IS NOT OLD.provider_id OR NEW.media_type IS NOT OLD.media_type OR NEW.revision!=OLD.revision+1 THEN RAISE(ABORT,'invalid processing policy revision') END;
 SELECT CASE WHEN NEW.enabled=1 AND NOT EXISTS(SELECT 1 FROM completed_download_handling_settings WHERE media_type=NEW.media_type AND enabled=1) THEN RAISE(ABORT,'completed handling disabled') END;
 SELECT CASE WHEN (NEW.enabled=1 OR NEW.provider_revision IS NOT OLD.provider_revision) AND NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.revision=NEW.provider_revision AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=NEW.media_type AND (NEW.enabled=0 OR p.enabled=1)) THEN RAISE(ABORT,'stale processing policy') END;
END;
-- The transfer of this scan was not chosen by a user, so it may change for a file. A copy started for
-- a torrent may link instead. A move that continues an automatic scan may copy.
ALTER TABLE downloaded_scan_commands ADD COLUMN prefer_hardlink INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(prefer_hardlink)='integer' AND prefer_hardlink IN (0,1));
-- Snapshots applied before this setting existed did not decide it.
ALTER TABLE snapshot_imports ADD COLUMN use_hardlinks_version INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(use_hardlinks_version)='integer' AND use_hardlinks_version IN (0,1));
-- An automatic scan copies a file it cannot remove from its folder.
DROP TRIGGER scan_import_facts_admit;
CREATE TRIGGER scan_import_facts_admit BEFORE INSERT ON scan_import_facts BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM downloaded_scan_children c JOIN downloaded_scan_commands p ON p.id=c.command_id JOIN operations o ON o.id=NEW.operation_id JOIN import_journal j ON j.operation_id=o.id JOIN quality_definitions q ON q.media_type=p.media_type AND q.quality_id=NEW.quality_id WHERE c.id=NEW.child_id AND c.command_id=NEW.command_id AND c.selected=1 AND c.disposition='ready' AND c.operation_id IS NULL AND p.status='running' AND p.cancel_requested=0 AND p.inventory_revision=NEW.inventory_revision AND p.run_generation=NEW.run_generation AND (p.predecessor_operation_id IS NULL OR EXISTS(SELECT 1 FROM import_journal predecessor JOIN import_history h ON h.operation_id=predecessor.operation_id WHERE predecessor.operation_id=p.predecessor_operation_id AND predecessor.phase='complete')) AND j.phase='preview' AND j.path_failure_code IS NULL AND j.error_code IS NULL AND o.source=c.source_path AND o.destination=c.destination AND (o.mode=c.resolved_mode OR (o.mode='hardlink' AND c.resolved_mode='copy' AND p.prefer_hardlink=1) OR (o.mode='copy' AND c.resolved_mode='move' AND (p.automatic=1 OR p.prefer_hardlink=1))) AND NEW.quality_id=c.quality_id AND NEW.revision_json=c.revision_json AND NEW.edition IS c.edition AND ((p.media_type='movies' AND o.media_type='movie' AND o.movie_id=c.movie_id) OR (p.media_type='tv' AND o.media_type='episode' AND o.episode_id=(SELECT min(m.episode_id) FROM downloaded_scan_child_episodes m WHERE m.child_id=c.id)))) THEN RAISE(ABORT,'invalid scan producer authority') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM rss_candidate_imports WHERE operation_id=NEW.operation_id) OR EXISTS(SELECT 1 FROM manual_import_commands WHERE operation_id=NEW.operation_id) THEN RAISE(ABORT,'operation already has a producer') END;
 -- Quality revisions are bounded nonnegative integers, distinct from protocol envelope version1.
 SELECT CASE WHEN json_type(NEW.revision_json,'$.version') IS NOT 'integer' OR json_extract(NEW.revision_json,'$.version') NOT BETWEEN 0 AND 2147483647 OR json_type(NEW.revision_json,'$.real') IS NOT 'integer' OR json_extract(NEW.revision_json,'$.real') NOT BETWEEN 0 AND 2147483647 OR json_type(NEW.revision_json,'$.is_repack') NOT IN ('true','false') OR json_type(NEW.revision_json,'$.is_repack') IS NULL OR (SELECT count(*) FROM json_each(NEW.revision_json))!=3 THEN RAISE(ABORT,'invalid scan quality revision') END;
 SELECT CASE WHEN (json_type(NEW.comparison_facts_json,'$.version') IS NOT 'integer' OR json_extract(NEW.comparison_facts_json,'$.version') IS NOT 1) THEN RAISE(ABORT,'invalid scan comparison facts') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM downloaded_scan_child_episodes m JOIN episodes e ON e.id=m.episode_id WHERE m.child_id=NEW.child_id AND e.episode_file_id IS NOT m.expected_old_episode_file_id) OR EXISTS(SELECT 1 FROM downloaded_scan_children c WHERE c.id=NEW.child_id AND c.movie_id IS NOT NULL AND c.expected_old_movie_file_id IS NOT (SELECT id FROM movie_files WHERE movie_id=c.movie_id)) THEN RAISE(ABORT,'scan old association changed') END;
END;
