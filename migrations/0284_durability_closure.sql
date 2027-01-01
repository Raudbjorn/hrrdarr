-- Durability closure schema:
-- 1. Rebuild `operation_episodes` without `ON DELETE CASCADE` on `episode_id` (matching
--    0245_history_outlives_titles.sql) so deleting a series preserves multi-episode import history.
-- 2. Add durable `library_removals` journal table for crash-safe owner removal & restart recovery.
-- 3. Widen `rss_candidates` submission-identity triggers to validate both v1 (single target) and
--    v2 (ordered unique multi-episode pack) receipts while preserving full v1 compatibility.
-- 4. Persist resumable `(cursor_query_index, cursor_offset, cursor_done)` search fan-out cursors
--    on `search_command_indexers` plus per-command cursor/sealed-page staging tables.

-- 1. Preserve multi-episode manual import membership when a series is removed.
PRAGMA legacy_alter_table=ON;
CREATE TABLE operation_episodes_next (
 operation_id TEXT NOT NULL REFERENCES operations(id) ON DELETE RESTRICT,
 episode_id INTEGER NOT NULL CHECK(typeof(episode_id)='integer' AND episode_id BETWEEN 1 AND 9007199254740991),
 PRIMARY KEY(operation_id,episode_id)
) STRICT, WITHOUT ROWID;
INSERT INTO operation_episodes_next(operation_id,episode_id)
 SELECT operation_id,episode_id FROM operation_episodes;
ALTER TABLE operation_episodes RENAME TO operation_episodes_previous;
ALTER TABLE operation_episodes_next RENAME TO operation_episodes;
DROP TABLE operation_episodes_previous;
PRAGMA legacy_alter_table=OFF;
CREATE INDEX operation_episodes_episode ON operation_episodes(episode_id,operation_id);
CREATE TRIGGER operation_episodes_admit BEFORE INSERT ON operation_episodes
WHEN NOT EXISTS(
 SELECT 1 FROM operations o
 JOIN episodes anchor ON anchor.id=o.episode_id
 JOIN episodes member ON member.id=NEW.episode_id
 WHERE o.id=NEW.operation_id AND o.media_type='episode' AND member.series_id=anchor.series_id
)
BEGIN SELECT RAISE(ABORT,'operation episode must belong to the operation series'); END;
CREATE TRIGGER operation_episodes_live_target BEFORE INSERT ON operation_episodes
WHEN NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id)
BEGIN SELECT RAISE(ABORT,'operation_episodes needs an existing title'); END;

-- 2. Durable library-owner removal journal.
CREATE TABLE library_removals (
 id TEXT PRIMARY KEY NOT NULL CHECK(typeof(id)='text' AND length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-' AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32 AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
 batch_id TEXT NOT NULL CHECK(typeof(batch_id)='text' AND length(batch_id)=36 AND substr(batch_id,9,1)='-' AND substr(batch_id,14,1)='-' AND substr(batch_id,19,1)='-' AND substr(batch_id,24,1)='-' AND length(replace(batch_id,'-',''))=32 AND replace(batch_id,'-','') NOT GLOB '*[^0-9a-f]*'),
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 owner_id INTEGER NOT NULL CHECK(typeof(owner_id)='integer' AND owner_id BETWEEN 1 AND 9007199254740991),
 external_id INTEGER CHECK(external_id IS NULL OR (typeof(external_id)='integer' AND external_id BETWEEN 1 AND 9007199254740991)),
 owner_incarnation INTEGER NOT NULL CHECK(typeof(owner_incarnation)='integer' AND owner_incarnation BETWEEN 1 AND 9007199254740991),
 owner_title TEXT NOT NULL CHECK(typeof(owner_title)='text' AND length(CAST(owner_title AS BLOB)) BETWEEN 1 AND 4096 AND instr(owner_title,char(0))=0),
 owner_year INTEGER CHECK(owner_year IS NULL OR (typeof(owner_year)='integer' AND owner_year BETWEEN 1 AND 9999)),
 owner_path TEXT NOT NULL CHECK(typeof(owner_path)='text' AND length(CAST(owner_path AS BLOB)) BETWEEN 2 AND 4096 AND substr(owner_path,1,1)='/' AND instr(owner_path,char(0))=0),
 owner_dir_identity_json TEXT CHECK(owner_dir_identity_json IS NULL OR (typeof(owner_dir_identity_json)='text' AND length(CAST(owner_dir_identity_json AS BLOB))<=4096 AND json_valid(owner_dir_identity_json) AND json_type(owner_dir_identity_json)='object')),
 recycle_bin_revision INTEGER NOT NULL CHECK(typeof(recycle_bin_revision)='integer' AND recycle_bin_revision BETWEEN 1 AND 9007199254740991),
 recycle_bin_path TEXT CHECK(recycle_bin_path IS NULL OR (typeof(recycle_bin_path)='text' AND length(CAST(recycle_bin_path AS BLOB)) BETWEEN 2 AND 4096 AND substr(recycle_bin_path,1,1)='/' AND substr(recycle_bin_path,-1)!='/' AND instr(recycle_bin_path,char(0))=0)),
 requested_mode TEXT NOT NULL CHECK(requested_mode IN ('keep_files','delete_files')),
 file_deletion_mode TEXT CHECK(file_deletion_mode IS NULL OR file_deletion_mode IN ('recycle','permanent')),
 add_import_exclusion INTEGER NOT NULL DEFAULT 0 CHECK(typeof(add_import_exclusion)='integer' AND add_import_exclusion IN (0,1)),
 snapshot_json TEXT NOT NULL CHECK(typeof(snapshot_json)='text' AND length(CAST(snapshot_json AS BLOB))<=262144 AND json_valid(snapshot_json) AND json_type(snapshot_json)='object' AND json_type(snapshot_json,'$.file_ids')='array' AND json_type(snapshot_json,'$.tag_ids')='array'),
 state TEXT NOT NULL DEFAULT 'admitted' CHECK(state IN ('admitted','deleting_files','committing','completed','failed','cancelled')),
 error_code TEXT CHECK(error_code IS NULL OR (typeof(error_code)='text' AND length(error_code) BETWEEN 1 AND 64 AND error_code NOT GLOB '*[^a-z0-9_]*')),
 error_message TEXT CHECK(error_message IS NULL OR (typeof(error_message)='text' AND length(CAST(error_message AS BLOB)) BETWEEN 1 AND 1024 AND instr(error_message,char(0))=0)),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(typeof(updated_at)='integer' AND updated_at BETWEEN created_at AND 9007199254740991),
 completed_at INTEGER CHECK(completed_at IS NULL OR (typeof(completed_at)='integer' AND completed_at BETWEEN created_at AND 9007199254740991)),
 CHECK((requested_mode='keep_files' AND file_deletion_mode IS NULL) OR (requested_mode='delete_files' AND file_deletion_mode IS NOT NULL)),
 CHECK(add_import_exclusion=0 OR external_id IS NOT NULL),
 CHECK((state IN ('admitted','deleting_files','committing') AND completed_at IS NULL) OR (state IN ('completed','failed','cancelled') AND completed_at IS NOT NULL)),
 CHECK(state!='failed' OR error_code IS NOT NULL),
 CHECK(state!='completed' OR (error_code IS NULL AND error_message IS NULL))
) STRICT;
CREATE UNIQUE INDEX library_removals_active_owner ON library_removals(media_type,owner_id) WHERE state IN ('admitted','deleting_files','committing');
CREATE INDEX library_removals_active_due ON library_removals(state,created_at,id) WHERE state IN ('admitted','deleting_files','committing');
CREATE INDEX library_removals_owner_history ON library_removals(media_type,owner_id,created_at,id);
CREATE TRIGGER library_removals_immutable BEFORE UPDATE ON library_removals
BEGIN
 SELECT CASE WHEN NEW.id IS NOT OLD.id OR NEW.batch_id IS NOT OLD.batch_id OR NEW.media_type IS NOT OLD.media_type OR NEW.owner_id IS NOT OLD.owner_id OR NEW.external_id IS NOT OLD.external_id OR NEW.owner_incarnation IS NOT OLD.owner_incarnation OR NEW.owner_title IS NOT OLD.owner_title OR NEW.owner_year IS NOT OLD.owner_year OR NEW.owner_path IS NOT OLD.owner_path OR NEW.owner_dir_identity_json IS NOT OLD.owner_dir_identity_json OR NEW.recycle_bin_revision IS NOT OLD.recycle_bin_revision OR NEW.recycle_bin_path IS NOT OLD.recycle_bin_path OR NEW.requested_mode IS NOT OLD.requested_mode OR NEW.file_deletion_mode IS NOT OLD.file_deletion_mode OR NEW.add_import_exclusion IS NOT OLD.add_import_exclusion OR NEW.snapshot_json IS NOT OLD.snapshot_json OR NEW.created_at IS NOT OLD.created_at THEN RAISE(ABORT,'library removal intent is immutable') END;
 SELECT CASE WHEN NOT (
  (OLD.state='admitted' AND NEW.state IN ('admitted','deleting_files','committing','completed','failed','cancelled'))
  OR (OLD.state='deleting_files' AND NEW.state IN ('deleting_files','committing','completed','failed'))
  OR (OLD.state='committing' AND NEW.state IN ('committing','completed','failed'))
 ) THEN RAISE(ABORT,'invalid library removal transition') END;
END;
CREATE TRIGGER library_removals_retained BEFORE DELETE ON library_removals
BEGIN SELECT RAISE(ABORT,'library removal journal must be retained'); END;

-- 3. Support version 2 multi-episode SubmissionIdentity alongside version 1.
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
     WHERE o.id=NEW.search_result_id AND c.media_type='movies' AND (coalesce((SELECT json_extract(g.captured_target_json,'$.movie_id') FROM search_movie_grabs g WHERE g.result_id=o.id),c.requested_movie_id)=NEW.movie_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive'))
 ) THEN RAISE(ABORT,'movie differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND (
   json_extract(NEW.submission_identity_json,'$.version') NOT IN (1,2)
   OR (json_extract(NEW.submission_identity_json,'$.version')=1 AND (
     json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT CASE WHEN NEW.media_type='tv' THEN 'episode' ELSE 'movie' END
     OR (CASE WHEN NEW.media_type='tv' THEN NOT EXISTS(SELECT 1 FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id AND e.episode_id=json_extract(NEW.submission_identity_json,'$.target.id')) ELSE json_extract(NEW.submission_identity_json,'$.target.id') IS NOT NEW.movie_id END)
   ))
   OR (json_extract(NEW.submission_identity_json,'$.version')=2 AND (
     NEW.media_type IS NOT 'tv'
     OR json_extract(NEW.submission_identity_json,'$.series_id') IS NOT NEW.series_id
     OR json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT 'episode'
     OR json_type(NEW.submission_identity_json,'$.episode_ids') IS NOT 'array'
     OR json_array_length(NEW.submission_identity_json,'$.episode_ids')<2
     OR json_extract(NEW.submission_identity_json,'$.target.id') IS NOT json_extract(NEW.submission_identity_json,'$.episode_ids[0]')
     OR (SELECT count(*) FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id)!=json_array_length(NEW.submission_identity_json,'$.episode_ids')
     OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.episode_ids') j WHERE NOT EXISTS(SELECT 1 FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id AND e.series_id=NEW.series_id AND e.episode_id=j.value))
   ))
   OR json_type(NEW.submission_identity_json,'$.hashes') IS NOT 'array'
   OR json_array_length(NEW.submission_identity_json,'$.hashes') NOT BETWEEN 1 AND 2
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') WHERE type!='text' OR length(value) NOT IN (40,64) OR value GLOB '*[^0-9a-f]*')
   OR (SELECT count(DISTINCT value) FROM json_each(NEW.submission_identity_json,'$.hashes'))!=json_array_length(NEW.submission_identity_json,'$.hashes')
 ) THEN RAISE(ABORT,'invalid submission identity') END;
 SELECT CASE WHEN NEW.status='submitting' AND EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') j WHERE NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.client_id=NEW.client_id AND h.hash=j.value AND h.candidate_id=NEW.id)) THEN RAISE(ABORT,'dispatch requires complete hash ownership') END;
END;

DROP TRIGGER rss_identity_closed;
CREATE TRIGGER rss_identity_closed BEFORE UPDATE OF status,submission_identity_json ON rss_candidates
WHEN NEW.status='prepared' AND (
 json_type(NEW.submission_identity_json,'$.version') IS NOT 'integer'
 OR json_extract(NEW.submission_identity_json,'$.version') NOT IN (1,2)
 OR (json_extract(NEW.submission_identity_json,'$.version')=1 AND (
   (SELECT count(*) FROM json_each(NEW.submission_identity_json)) NOT BETWEEN 5 AND 7
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json) WHERE key NOT IN ('version','target','hashes','settings_fingerprint','payload_sha256','freebox_first','freebox_stop_ratio'))
 ))
 OR (json_extract(NEW.submission_identity_json,'$.version')=2 AND (
   (SELECT count(*) FROM json_each(NEW.submission_identity_json)) NOT BETWEEN 7 AND 9
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json) WHERE key NOT IN ('version','target','series_id','episode_ids','hashes','settings_fingerprint','payload_sha256','freebox_first','freebox_stop_ratio'))
   OR json_type(NEW.submission_identity_json,'$.series_id') IS NOT 'integer'
   OR json_extract(NEW.submission_identity_json,'$.series_id') NOT BETWEEN 1 AND 9007199254740991
   OR json_type(NEW.submission_identity_json,'$.episode_ids') IS NOT 'array'
   OR json_array_length(NEW.submission_identity_json,'$.episode_ids')<2
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.episode_ids') WHERE type!='integer' OR value NOT BETWEEN 1 AND 9007199254740991)
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.episode_ids') a JOIN json_each(NEW.submission_identity_json,'$.episode_ids') b ON b.key=a.key+1 WHERE a.value>=b.value)
   OR json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT 'episode'
   OR json_extract(NEW.submission_identity_json,'$.target.id') IS NOT json_extract(NEW.submission_identity_json,'$.episode_ids[0]')
 ))
 OR json_type(NEW.submission_identity_json,'$.target') IS NOT 'object'
 OR (SELECT count(*) FROM json_each(NEW.submission_identity_json,'$.target'))!=2
 OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.target') WHERE key NOT IN ('media_type','id'))
 OR json_type(NEW.submission_identity_json,'$.target.id') IS NOT 'integer'
 OR json_type(NEW.submission_identity_json,'$.settings_fingerprint') IS NOT 'text'
 OR length(json_extract(NEW.submission_identity_json,'$.settings_fingerprint'))!=64
 OR json_extract(NEW.submission_identity_json,'$.settings_fingerprint') GLOB '*[^0-9a-f]*'
 OR json_type(NEW.submission_identity_json,'$.payload_sha256') IS NOT 'text'
 OR length(json_extract(NEW.submission_identity_json,'$.payload_sha256'))!=64
 OR json_extract(NEW.submission_identity_json,'$.payload_sha256') GLOB '*[^0-9a-f]*'
 OR (SELECT count(DISTINCT length(value)) FROM json_each(NEW.submission_identity_json,'$.hashes'))!=json_array_length(NEW.submission_identity_json,'$.hashes')
 OR (json_type(NEW.submission_identity_json,'$.freebox_first') IS NOT NULL AND json_type(NEW.submission_identity_json,'$.freebox_first') NOT IN ('true','false'))
 OR (json_type(NEW.submission_identity_json,'$.freebox_stop_ratio') IS NOT NULL AND (json_type(NEW.submission_identity_json,'$.freebox_stop_ratio') IS NOT 'integer' OR json_extract(NEW.submission_identity_json,'$.freebox_stop_ratio') NOT BETWEEN 1 AND 100000))
)
BEGIN SELECT RAISE(ABORT,'submission identity must contain only validated receipt facts'); END;

-- 4. Persisted resumable cursor & sealed page staging for search fan-out.
ALTER TABLE search_command_indexers ADD COLUMN cursor_query_index INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(cursor_query_index)='integer' AND cursor_query_index BETWEEN 0 AND 1024);
ALTER TABLE search_command_indexers ADD COLUMN cursor_offset INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(cursor_offset)='integer' AND cursor_offset BETWEEN 0 AND 9007199254740991);
ALTER TABLE search_command_indexers ADD COLUMN cursor_done INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(cursor_done)='integer' AND cursor_done IN (0,1));

CREATE TABLE search_fetch_cursors (
 command_id TEXT NOT NULL REFERENCES search_commands(id) ON DELETE CASCADE,
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 query_phase INTEGER NOT NULL DEFAULT 0 CHECK(query_phase IN (0,1)),
 cursor_query_index INTEGER NOT NULL DEFAULT 0 CHECK(cursor_query_index BETWEEN 0 AND 1024),
 cursor_offset INTEGER NOT NULL DEFAULT 0 CHECK(cursor_offset BETWEEN 0 AND 9007199254740991),
 pages_fetched INTEGER NOT NULL DEFAULT 0 CHECK(pages_fetched BETWEEN 0 AND 100),
 cursor_done INTEGER NOT NULL DEFAULT 0 CHECK(cursor_done IN (0,1)),
 PRIMARY KEY(command_id,indexer_id,query_phase)
) STRICT, WITHOUT ROWID;

CREATE TABLE search_fetch_pages (
 command_id TEXT NOT NULL REFERENCES search_commands(id) ON DELETE CASCADE,
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 indexer_revision INTEGER NOT NULL CHECK(indexer_revision BETWEEN 1 AND 9007199254740991),
 query_phase INTEGER NOT NULL DEFAULT 0 CHECK(query_phase IN (0,1)),
 page_ordinal INTEGER NOT NULL CHECK(page_ordinal BETWEEN 0 AND 99),
 item_ordinal INTEGER NOT NULL CHECK(item_ordinal BETWEEN 0 AND 999),
 sealed_payload BLOB NOT NULL CHECK(length(sealed_payload) BETWEEN 29 AND 131072),
 PRIMARY KEY(command_id,indexer_id,query_phase,page_ordinal,item_ordinal)
) STRICT, WITHOUT ROWID;
