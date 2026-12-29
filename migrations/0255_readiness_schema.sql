-- Readiness foundation schema: series file deletion commands, multi-episode manual import
-- membership, interactive grab overrides, cross-indexer search sources, TV scene aliases,
-- editable file scene_name, Linux import permissions/file_date, series TVMaze ID, and
-- expanded V3 command batch families.

-- 1. Series-wide file deletion commands (cmd.009 DeleteSeriesFilesCommand).
CREATE TABLE series_file_delete_commands (
 id TEXT PRIMARY KEY CHECK(length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-' AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32 AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
 series_id INTEGER NOT NULL CHECK(series_id BETWEEN 1 AND 9007199254740991),
 priority INTEGER NOT NULL DEFAULT 0 CHECK(priority IN (0,1)),
 status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','retry_wait','succeeded','failed','cancelled')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 3),
 next_attempt_at INTEGER NOT NULL CHECK(next_attempt_at BETWEEN 0 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 started_at INTEGER CHECK(started_at IS NULL OR started_at BETWEEN 0 AND 9007199254740991),
 completed_at INTEGER CHECK(completed_at IS NULL OR completed_at BETWEEN 0 AND 9007199254740991),
 error_code TEXT CHECK(error_code IS NULL OR (length(error_code) BETWEEN 1 AND 64 AND error_code NOT GLOB '*[^a-z0-9_]*')),
 files_deleted INTEGER NOT NULL DEFAULT 0 CHECK(files_deleted BETWEEN 0 AND 9007199254740991),
 CHECK((status IN ('queued','running','retry_wait') AND completed_at IS NULL) OR (status IN ('succeeded','failed','cancelled') AND completed_at IS NOT NULL)),
 CHECK(status!='queued' OR (attempts=0 AND started_at IS NULL AND files_deleted=0)),
 CHECK(status NOT IN ('running','succeeded','retry_wait') OR (attempts>0 AND started_at IS NOT NULL)),
 CHECK(status!='retry_wait' OR attempts<3),
 CHECK((status IN ('failed','retry_wait') AND error_code IS NOT NULL) OR (status NOT IN ('failed','retry_wait') AND error_code IS NULL))
) STRICT;
CREATE UNIQUE INDEX series_file_delete_active ON series_file_delete_commands(series_id) WHERE status IN ('queued','running','retry_wait');
CREATE INDEX series_file_delete_ready ON series_file_delete_commands(status,next_attempt_at,priority,created_at,id);
CREATE INDEX series_file_delete_history ON series_file_delete_commands(created_at,id);
CREATE TRIGGER series_file_delete_admit BEFORE INSERT ON series_file_delete_commands
BEGIN
 SELECT CASE WHEN (SELECT count(*) FROM series_file_delete_commands WHERE status IN ('queued','running','retry_wait'))>=1024 THEN RAISE(ABORT,'series file delete capacity reached') END;
 SELECT CASE WHEN NEW.status!='queued' OR NEW.attempts!=0 OR NEW.files_deleted!=0 THEN RAISE(ABORT,'commands must be enqueued') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM series WHERE id=NEW.series_id) THEN RAISE(ABORT,'series_file_delete_commands needs an existing series') END;
END;
CREATE TRIGGER series_file_delete_transition BEFORE UPDATE ON series_file_delete_commands
BEGIN
 SELECT CASE WHEN NEW.id IS NOT OLD.id OR NEW.series_id IS NOT OLD.series_id OR NEW.priority IS NOT OLD.priority OR NEW.created_at IS NOT OLD.created_at THEN RAISE(ABORT,'command identity is immutable') END;
 SELECT CASE WHEN NOT ((OLD.status IN ('queued','retry_wait') AND NEW.status IN ('running','cancelled','failed')) OR (OLD.status='running' AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled'))) THEN RAISE(ABORT,'invalid command transition') END;
 SELECT CASE WHEN NEW.attempts != OLD.attempts + CASE WHEN NEW.status='running' AND OLD.status IN ('queued','retry_wait') THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid command attempt counter') END;
END;
CREATE TRIGGER series_file_delete_delete_active BEFORE DELETE ON series_file_delete_commands WHEN OLD.status IN ('queued','running','retry_wait')
BEGIN SELECT RAISE(ABORT,'active commands cannot be deleted'); END;

-- 2. Multi-episode manual import membership (matching import_history_episodes).
CREATE TABLE operation_episodes (
 operation_id TEXT NOT NULL REFERENCES operations(id) ON DELETE RESTRICT,
 episode_id INTEGER NOT NULL REFERENCES episodes(id) ON DELETE CASCADE,
 PRIMARY KEY(operation_id,episode_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX operation_episodes_episode ON operation_episodes(episode_id,operation_id);
CREATE TRIGGER operation_episodes_admit BEFORE INSERT ON operation_episodes
WHEN NOT EXISTS(
 SELECT 1 FROM operations o
 JOIN episodes anchor ON anchor.id=o.episode_id
 JOIN episodes member ON member.id=NEW.episode_id
 WHERE o.id=NEW.operation_id AND o.media_type='episode' AND member.series_id=anchor.series_id
)
BEGIN SELECT RAISE(ABORT,'operation episode must belong to the operation series'); END;

-- Allow multi-episode manual imports (backed by operation_episodes) to record member history rows.
DROP TRIGGER scan_history_member_admit;
CREATE TRIGGER scan_history_member_admit BEFORE INSERT ON import_history_episodes BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM import_history h JOIN scan_import_facts f ON f.operation_id=h.operation_id JOIN downloaded_scan_child_episodes m ON m.child_id=f.child_id JOIN episodes e ON e.id=m.episode_id JOIN episode_files ef ON ef.id=e.episode_file_id WHERE h.operation_id=NEW.operation_id AND h.media_type='episode' AND m.episode_id=NEW.episode_id AND e.series_id=m.series_id AND ef.series_id=m.series_id AND ef.id=NEW.episode_file_id AND h.episode_file_id=ef.id AND ef.path=h.destination)
  AND NOT EXISTS(SELECT 1 FROM import_history h JOIN operation_episodes oe ON oe.operation_id=h.operation_id JOIN episodes e ON e.id=oe.episode_id JOIN episode_files ef ON ef.id=e.episode_file_id WHERE h.operation_id=NEW.operation_id AND h.media_type='episode' AND oe.episode_id=NEW.episode_id AND ef.series_id=e.series_id AND ef.id=NEW.episode_file_id AND h.episode_file_id=ef.id AND ef.path=h.destination)
 THEN RAISE(ABORT,'invalid scan history membership') END;
END;

-- 3. Interactive grab overrides and additive cross-indexer search sources.
ALTER TABLE rss_candidates ADD COLUMN override_json TEXT
 CHECK(override_json IS NULL OR (length(CAST(override_json AS BLOB))<=16384 AND json_valid(override_json) AND json_type(override_json)='object'));

CREATE TABLE search_command_indexers (
 command_id TEXT NOT NULL REFERENCES search_commands(id) ON DELETE CASCADE,
 position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 127),
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 indexer_revision INTEGER NOT NULL CHECK(indexer_revision BETWEEN 1 AND 9007199254740991),
 PRIMARY KEY(command_id,position),
 UNIQUE(command_id,indexer_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE search_result_sources (
 result_id TEXT PRIMARY KEY REFERENCES search_results(id) ON DELETE CASCADE,
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 indexer_revision INTEGER NOT NULL CHECK(indexer_revision BETWEEN 1 AND 9007199254740991)
) STRICT, WITHOUT ROWID;

CREATE TABLE tv_search_group_indexers (
 group_id TEXT NOT NULL REFERENCES tv_search_groups(id) ON DELETE CASCADE,
 position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 127),
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 indexer_revision INTEGER NOT NULL CHECK(indexer_revision BETWEEN 1 AND 9007199254740991),
 PRIMARY KEY(group_id,position),
 UNIQUE(group_id,indexer_id)
) STRICT, WITHOUT ROWID;

DROP TRIGGER tv_search_member_admit;
CREATE TRIGGER tv_search_member_admit BEFORE INSERT ON tv_search_members
WHEN NEW.status!='queued' OR NOT EXISTS (
 SELECT 1 FROM tv_search_groups g JOIN wanted_tv_scopes w ON w.command_id=NEW.command_id
 JOIN search_commands c ON c.id=w.command_id
 WHERE g.id=NEW.group_id AND g.series_id=w.series_id AND g.season IS w.season
 AND ((g.indexer_id=c.indexer_id AND g.indexer_revision=c.indexer_revision)
  OR EXISTS(SELECT 1 FROM tv_search_group_indexers gi WHERE gi.group_id=g.id AND gi.indexer_id=c.indexer_id AND gi.indexer_revision=c.indexer_revision))
 AND c.media_type='tv' AND c.requested_episode_id=NEW.episode_id AND c.status='queued'
)
BEGIN SELECT RAISE(ABORT,'invalid TV search member'); END;

DROP TRIGGER rss_candidate_admit;
CREATE TRIGGER rss_candidate_admit BEFORE INSERT ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.status='pending' AND (SELECT count(*) FROM rss_dispatch_slots)>=1024 THEN RAISE(ABORT,'RSS candidate capacity reached') END;
 -- A selected offer is transferred by the mandatory AFTER trigger in this same statement.
 SELECT CASE WHEN (SELECT bytes FROM release_payload_usage)+coalesce(length(NEW.private_payload),0)-coalesce((SELECT length(private_payload) FROM search_results WHERE id=NEW.search_result_id AND selected_candidate_id IS NULL),0)>16777216 THEN RAISE(ABORT,'release payload capacity reached') END;
 SELECT CASE WHEN NEW.status NOT IN ('pending','rejected') OR NEW.attempts!=0 OR NEW.submission_identity_json IS NOT NULL THEN RAISE(ABORT,'invalid initial RSS candidate state') END;
 SELECT CASE WHEN NEW.override_json IS NOT NULL AND (NEW.search_result_id IS NULL OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND c.mode='interactive')) THEN RAISE(ABORT,'override requires interactive search result') END;
 SELECT CASE WHEN NEW.search_result_id IS NULL AND NEW.command_id IS NULL AND NOT EXISTS(
     SELECT 1 FROM release_push_receipts p WHERE p.candidate_id=NEW.id
       AND p.fingerprint=NEW.fingerprint
       AND json_extract(p.source_json,'$.media_type')=NEW.media_type
       AND json_extract(p.source_json,'$.indexer_id')=NEW.indexer_id
       AND json_extract(p.source_json,'$.indexer_revision')=NEW.indexer_revision
       AND json_extract(p.source_json,'$.selection_kind')=NEW.selection_kind
       AND json_extract(p.source_json,'$.client_id') IS NEW.client_id
       AND json_extract(p.source_json,'$.client_revision') IS NEW.client_revision
       AND json_extract(p.captured_target_json,'$.media_type')=NEW.media_type
       AND (NEW.status='rejected' OR
           (NEW.media_type='movies' AND json_extract(p.captured_target_json,'$.movie_id')=NEW.movie_id) OR
           (NEW.media_type='tv' AND json_extract(p.captured_target_json,'$.series_id')=NEW.series_id))
 ) THEN RAISE(ABORT,'candidate requires matching release push receipt') END;
 SELECT CASE WHEN (NEW.command_id IS NOT NULL OR NEW.search_result_id IS NOT NULL)
   AND EXISTS(SELECT 1 FROM release_push_receipts WHERE candidate_id=NEW.id)
   THEN RAISE(ABORT,'candidate cannot mix release origins') END;
 SELECT CASE WHEN NEW.search_result_id IS NULL AND NEW.command_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM rss_commands c WHERE c.id=NEW.command_id AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision AND c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision) THEN RAISE(ABORT,'candidate requires matching RSS command') END;
 SELECT CASE WHEN NEW.search_result_id IS NOT NULL AND (NEW.command_id IS NOT NULL OR NEW.status!='pending' OR NOT EXISTS(
   SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
   WHERE o.id=NEW.search_result_id AND o.selected_candidate_id IS NULL AND o.private_payload IS NOT NULL
     AND o.expires_at>unixepoch() AND c.fetch_complete=1
     AND ((c.mode='automatic' AND c.status='running') OR (c.mode='interactive' AND c.status='succeeded'))
     AND c.media_type=NEW.media_type
     AND ((c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision)
       OR EXISTS(SELECT 1 FROM search_command_indexers sci WHERE sci.command_id=c.id AND sci.indexer_id=NEW.indexer_id AND sci.indexer_revision=NEW.indexer_revision))
     AND ((c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision)
       OR (c.mode='interactive' AND c.selection_kind='default' AND NEW.selection_kind='explicit' AND EXISTS(
         SELECT 1 FROM providers p JOIN provider_implementations k ON k.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
         JOIN providers a ON a.id=NEW.indexer_id AND a.revision=NEW.indexer_revision AND a.enabled=1
         JOIN provider_implementations i ON i.implementation=a.implementation AND i.protocol=k.protocol
         WHERE p.id=NEW.client_id AND p.revision=NEW.client_revision AND p.enabled=1
           AND k.kind='download_client' AND i.kind='indexer')))
     AND o.fingerprint=NEW.fingerprint AND o.title=NEW.title
     AND ((c.media_type='movies' AND (NEW.movie_id=c.requested_movie_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive' AND NEW.movie_id IS NOT NULL)))
       OR (c.media_type='tv' AND (NEW.series_id=json_extract(c.captured_target_json,'$.series_id') OR (NEW.override_json IS NOT NULL AND c.mode='interactive' AND NEW.series_id IS NOT NULL))))
 )) THEN RAISE(ABORT,'candidate requires selectable captured search result') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
END;

DROP TRIGGER rss_candidate_transition;
CREATE TRIGGER rss_candidate_transition BEFORE UPDATE ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.selection_kind IS NOT OLD.selection_kind OR NEW.id IS NOT OLD.id OR NEW.media_type IS NOT OLD.media_type OR NEW.indexer_id IS NOT OLD.indexer_id OR NEW.indexer_revision IS NOT OLD.indexer_revision OR NEW.fingerprint IS NOT OLD.fingerprint OR NEW.title IS NOT OLD.title OR NEW.created_at IS NOT OLD.created_at OR (NEW.command_id IS NOT OLD.command_id AND NEW.command_id IS NOT NULL) THEN RAISE(ABORT,'candidate identity is immutable') END;
 SELECT CASE WHEN NEW.override_json IS NOT NULL AND (NEW.search_result_id IS NULL OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND c.mode='interactive')) THEN RAISE(ABORT,'override requires interactive search result') END;
 SELECT CASE WHEN NOT ((NEW.command_id IS NULL AND OLD.command_id IS NOT NULL AND NEW.id IS OLD.id AND NEW.media_type IS OLD.media_type AND NEW.indexer_id IS OLD.indexer_id AND NEW.indexer_revision IS OLD.indexer_revision AND NEW.client_id IS OLD.client_id AND NEW.client_revision IS OLD.client_revision AND NEW.fingerprint IS OLD.fingerprint AND NEW.title IS OLD.title AND NEW.created_at IS OLD.created_at AND NEW.private_payload IS OLD.private_payload AND NEW.series_id IS OLD.series_id AND NEW.movie_id IS OLD.movie_id AND NEW.status IS OLD.status AND NEW.decision_reasons_json IS OLD.decision_reasons_json AND NEW.not_before IS OLD.not_before AND NEW.submission_identity_json IS OLD.submission_identity_json AND NEW.observed_hash IS OLD.observed_hash AND NEW.attempts IS OLD.attempts AND NEW.updated_at IS OLD.updated_at AND NEW.error_code IS OLD.error_code AND NEW.override_json IS OLD.override_json) OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('pending','rejected','cancelled') AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted') AND NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=OLD.id AND h.client_id=OLD.client_id)) OR (OLD.status='pending' AND NEW.status IN ('pending','rejected','prepared','cancelled')) OR (OLD.status='prepared' AND NEW.status IN ('prepared','submitting','rejected','cancelled')) OR (OLD.selection_kind='legacy_fixed' AND OLD.status='submitting' AND NEW.status='rejected'
   AND NEW.command_id IS OLD.command_id AND NEW.not_before IS NULL
   AND (NEW.error_code IS 'provider_changed' OR NEW.error_code IS 'storage_error')
   AND json_array_length(NEW.decision_reasons_json)=1
   AND json_extract(NEW.decision_reasons_json,'$[0]') IS 'not_submitted')
 OR (OLD.status='submitting' AND NEW.status='pending' AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='prepared' AND a.error_code='local_storage_retry')) OR (OLD.status='submitting' AND NEW.status IN ('reconciling','observed','needs_attention')) OR (OLD.status='reconciling' AND NEW.status IN ('reconciling','needs_attention'))
 -- A read-only lookup may confirm this receipt's own add, never one that was not sent.
 OR (OLD.status='reconciling' AND NEW.status='observed' AND NEW.command_id IS OLD.command_id
   AND NEW.client_id IS OLD.client_id AND NEW.client_revision IS OLD.client_revision
   AND NEW.active_attempt IS OLD.active_attempt AND NEW.observed_hash IS NOT NULL
   AND NEW.error_code IS NULL AND NEW.not_before IS NULL
   AND (EXISTS(SELECT 1 FROM rss_add_dispatches d WHERE d.candidate_id=OLD.id AND d.client_id=OLD.client_id AND d.client_revision=OLD.client_revision)
    OR EXISTS(SELECT 1 FROM providers p WHERE p.id=OLD.client_id AND p.implementation IN ('torrentblackhole','usenetblackhole','pneumatic'))
    OR OLD.adopt_requested=1))
 OR (OLD.status='needs_attention' AND NEW.command_id IS OLD.command_id AND NEW.client_id IS OLD.client_id
   AND NEW.client_revision IS OLD.client_revision AND NEW.active_attempt IS OLD.active_attempt AND NEW.observed_hash IS OLD.observed_hash
   AND ((NEW.status='reconciling' AND NEW.adopt_requested=1) OR (NEW.status='cancelled' AND json_extract(NEW.decision_reasons_json,'$[0]') IS 'released_by_user')))
 ) THEN RAISE(ABORT,'invalid RSS candidate transition') END;
 SELECT CASE WHEN OLD.status!='pending' AND (NEW.series_id IS NOT OLD.series_id OR NEW.movie_id IS NOT OLD.movie_id OR NEW.override_json IS NOT OLD.override_json OR (NEW.submission_identity_json IS NOT OLD.submission_identity_json AND NOT (NEW.status='pending' AND NEW.submission_identity_json IS NULL AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted')))) THEN RAISE(ABORT,'prepared RSS target is immutable') END;
 SELECT CASE WHEN NEW.private_payload IS NOT OLD.private_payload AND NOT (NEW.private_payload IS NULL AND ((OLD.status='prepared' AND NEW.status='submitting') OR NEW.status IN ('rejected','cancelled') OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('observed','reconciling','needs_attention')))) THEN RAISE(ABORT,'RSS payload is immutable until dispatch') END;
 SELECT CASE WHEN NEW.attempts!=OLD.attempts+CASE WHEN NEW.status='reconciling' AND OLD.status IN ('submitting','reconciling') THEN 1 WHEN NEW.status='reconciling' AND OLD.status='needs_attention' AND OLD.attempts=0 THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid reconciliation attempt counter') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
 SELECT CASE WHEN NEW.status='prepared' AND ((NEW.media_type='tv' AND NOT EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id)) OR (NEW.media_type='movies' AND EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id))) THEN RAISE(ABORT,'unsupported dispatch target membership') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='tv' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id JOIN rss_candidate_episodes e ON e.candidate_id=NEW.id AND (e.episode_id=c.requested_episode_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive')) WHERE o.id=NEW.search_result_id) THEN RAISE(ABORT,'episode differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='movies' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(
     SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
     WHERE o.id=NEW.search_result_id AND c.media_type='movies' AND (c.requested_movie_id=NEW.movie_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive'))
 ) THEN RAISE(ABORT,'movie differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND (json_extract(NEW.submission_identity_json,'$.version') IS NOT 1 OR json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT CASE WHEN NEW.media_type='tv' THEN 'episode' ELSE 'movie' END OR (CASE WHEN NEW.media_type='tv' THEN NOT EXISTS(SELECT 1 FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id AND e.episode_id=json_extract(NEW.submission_identity_json,'$.target.id')) ELSE json_extract(NEW.submission_identity_json,'$.target.id') IS NOT NEW.movie_id END) OR json_type(NEW.submission_identity_json,'$.hashes') IS NOT 'array' OR json_array_length(NEW.submission_identity_json,'$.hashes') NOT BETWEEN 1 AND 2 OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') WHERE type!='text' OR length(value) NOT IN (40,64) OR value GLOB '*[^0-9a-f]*') OR (SELECT count(DISTINCT value) FROM json_each(NEW.submission_identity_json,'$.hashes'))!=json_array_length(NEW.submission_identity_json,'$.hashes')) THEN RAISE(ABORT,'invalid submission identity') END;
 SELECT CASE WHEN NEW.status='submitting' AND EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') j WHERE NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.client_id=NEW.client_id AND h.hash=j.value AND h.candidate_id=NEW.id)) THEN RAISE(ABORT,'dispatch requires complete hash ownership') END;
END;

-- 4. TV scene title aliases (job.011 refresh and api.022 parse).
CREATE TABLE series_scene_aliases (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
 alias TEXT NOT NULL CHECK(length(CAST(alias AS BLOB)) BETWEEN 1 AND 512 AND length(trim(alias))>0 AND instr(alias,char(0))=0),
 normalized_alias TEXT NOT NULL CHECK(length(CAST(normalized_alias AS BLOB)) BETWEEN 1 AND 512 AND length(trim(normalized_alias))>0 AND instr(normalized_alias,char(0))=0),
 scene_season INTEGER CHECK(scene_season IS NULL OR scene_season BETWEEN -1 AND 65535),
 source TEXT NOT NULL DEFAULT 'xem' CHECK(length(CAST(source AS BLOB)) BETWEEN 1 AND 64 AND source NOT GLOB '*[^a-z0-9_-]*')
) STRICT;
CREATE INDEX series_scene_aliases_normalized ON series_scene_aliases(normalized_alias);
CREATE INDEX series_scene_aliases_series ON series_scene_aliases(series_id);

-- 5. Editable file scene_name, Linux import permissions/file_date, and series TVMaze ID.
ALTER TABLE file_metadata ADD COLUMN scene_name TEXT CHECK(scene_name IS NULL OR (typeof(scene_name)='text' AND length(CAST(scene_name AS BLOB)) BETWEEN 1 AND 4096 AND instr(scene_name,char(0))=0));

ALTER TABLE import_policies ADD COLUMN set_permissions_linux INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(set_permissions_linux)='integer' AND set_permissions_linux IN (0,1));
ALTER TABLE import_policies ADD COLUMN chmod_folder TEXT NOT NULL DEFAULT '755'
 CHECK(typeof(chmod_folder)='text' AND length(CAST(chmod_folder AS BLOB)) BETWEEN 1 AND 64 AND instr(chmod_folder,char(0))=0);
ALTER TABLE import_policies ADD COLUMN chown_group TEXT
 CHECK(chown_group IS NULL OR (typeof(chown_group)='text' AND length(CAST(chown_group AS BLOB)) BETWEEN 1 AND 256 AND instr(chown_group,char(0))=0));
ALTER TABLE import_policies ADD COLUMN file_date TEXT NOT NULL DEFAULT 'none'
 CHECK(file_date IN ('none','local_air_date','utc_air_date','cinemas','release'));

ALTER TABLE series ADD COLUMN tvmaze_id INTEGER
 CHECK(tvmaze_id IS NULL OR (typeof(tvmaze_id)='integer' AND tvmaze_id BETWEEN 1 AND 9007199254740991));

-- 6. Expand V3 command batch member families while preserving existing rows.
CREATE TABLE v3_command_batch_members_next (
    wire_id INTEGER NOT NULL REFERENCES v3_command_batches(wire_id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 1023),
    family TEXT NOT NULL CHECK(family IN ('search','rss','downloads','rename','scan','list','backup','collections','health','pass','release','blocklist','recycle','housekeeping','scene','quality_reset','move','manual_import','series_file_delete','log_clear','update_install')),
    command_id TEXT NOT NULL CHECK(length(command_id)=36),
    owned INTEGER NOT NULL CHECK(owned IN (0,1)),
    PRIMARY KEY(wire_id,position)
) STRICT, WITHOUT ROWID;
INSERT INTO v3_command_batch_members_next(wire_id,position,family,command_id,owned)
 SELECT wire_id,position,family,command_id,owned FROM v3_command_batch_members;
DROP TABLE v3_command_batch_members;
ALTER TABLE v3_command_batch_members_next RENAME TO v3_command_batch_members;
