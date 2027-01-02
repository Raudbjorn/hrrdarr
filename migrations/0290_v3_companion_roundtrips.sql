-- Support Sonarr TV import-list tagExisting ('none', 'add', 'sync'), manual
-- historical grab failure/blocklisting after a download leaves the live client,
-- and failure/blocklisting of snapshot-imported grabbed history records.

ALTER TABLE import_lists ADD COLUMN tag_existing TEXT
 CHECK(tag_existing IS NULL OR (media_type='tv' AND tag_existing IN ('none','add','sync')));
UPDATE import_lists SET tag_existing='none' WHERE media_type='tv' AND tag_existing IS NULL;

DROP TRIGGER failed_receipt_only;
CREATE TRIGGER failed_receipt_only BEFORE INSERT ON download_failures
WHEN NOT EXISTS (SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND (
    (r.status='observed' AND (
        (NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status!='cancelled' AND NOT (p.status='blocked' AND p.scan_command_id IS NOT NULL))
         AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id))
        OR (NEW.manual=1 AND NEW.blocklisted=1 AND NEW.replacement='disabled' AND NEW.imported_operation IS NULL
         AND NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status IN ('queued','checking','importing')))
    ))
    OR (r.status='cancelled' AND r.attempts=0 AND r.search_result_id IS NULL AND NEW.manual=1
     AND NEW.blocklisted=1 AND NEW.replacement='disabled' AND NEW.policy_revision IS NULL
     AND NOT EXISTS (SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=r.id)
     AND NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status!='cancelled' AND NOT (p.status='blocked' AND p.scan_command_id IS NOT NULL))
     AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id))
  )
  AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=r.id AND (s.status NOT IN ('succeeded','failed','cancelled')
   OR EXISTS (SELECT 1 FROM downloaded_scan_children k JOIN import_journal j ON j.operation_id=k.operation_id
    WHERE k.command_id=s.id AND j.phase NOT IN ('preview','complete')))))
BEGIN SELECT RAISE(ABORT,'failure requires unprocessed receipt'); END;

CREATE TABLE snapshot_history_failures (
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 application TEXT NOT NULL CHECK(application IN ('sonarr','radarr')),
 fingerprint TEXT NOT NULL,
 source_id INTEGER NOT NULL CHECK(typeof(source_id)='integer' AND source_id BETWEEN 1 AND 9007199254740991),
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 series_id INTEGER REFERENCES series(id) ON DELETE CASCADE,
 episode_id INTEGER REFERENCES episodes(id) ON DELETE CASCADE,
 movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
 failed_at INTEGER NOT NULL CHECK(failed_at BETWEEN 0 AND 9007199254740991),
 allowed_at INTEGER CHECK(allowed_at BETWEEN 0 AND 9007199254740991),
 source_title TEXT NOT NULL CHECK(typeof(source_title)='text' AND length(CAST(source_title AS BLOB)) BETWEEN 1 AND 1024 AND instr(source_title,char(0))=0),
 download_id TEXT CHECK(download_id IS NULL OR (typeof(download_id)='text' AND length(CAST(download_id AS BLOB)) BETWEEN 1 AND 256 AND download_id NOT GLOB '*[^A-Za-z0-9._:-]*')),
 quality_id INTEGER CHECK(quality_id IS NULL OR (typeof(quality_id)='integer' AND quality_id BETWEEN 0 AND 9007199254740991)),
 quality_revision_json TEXT CHECK(quality_revision_json IS NULL OR (quality_id IS NOT NULL AND length(CAST(quality_revision_json AS BLOB))<=512 AND json_valid(quality_revision_json) AND json_type(quality_revision_json)='object')),
 languages_json TEXT CHECK(languages_json IS NULL OR (length(CAST(languages_json AS BLOB))<=512 AND json_valid(languages_json) AND json_type(languages_json)='array' AND json_array_length(languages_json)<=64)),
 UNIQUE(application,fingerprint,source_id),
 FOREIGN KEY(application,fingerprint,source_id) REFERENCES snapshot_history_events(application,fingerprint,source_id) ON DELETE RESTRICT,
 CHECK((application='sonarr' AND media_type='tv' AND series_id IS NOT NULL AND episode_id IS NOT NULL AND movie_id IS NULL)
    OR (application='radarr' AND media_type='movies' AND series_id IS NULL AND episode_id IS NULL AND movie_id IS NOT NULL))
) STRICT;
CREATE INDEX snapshot_history_failures_order ON snapshot_history_failures(failed_at DESC,id DESC);
CREATE INDEX snapshot_history_failures_series ON snapshot_history_failures(series_id) WHERE series_id IS NOT NULL AND allowed_at IS NULL;
CREATE INDEX snapshot_history_failures_movie ON snapshot_history_failures(movie_id) WHERE movie_id IS NOT NULL AND allowed_at IS NULL;
