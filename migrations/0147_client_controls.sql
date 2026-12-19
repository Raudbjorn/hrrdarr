-- Keep protocol options tied to a single configured media scope, not the endpoint.
CREATE TABLE download_scope_options (
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL,
 implementation TEXT NOT NULL,
 imported_category TEXT CHECK(imported_category IS NULL OR (implementation IN ('deluge','flood','rtorrent','utorrent','transmission') AND length(imported_category) BETWEEN 1 AND 64)),
 directory TEXT CHECK(directory IS NULL OR (implementation IN ('deluge','rtorrent') AND length(directory) BETWEEN 1 AND 1024)),
 completed_directory TEXT CHECK(completed_directory IS NULL OR ((implementation='deluge' OR (implementation='utorrent' AND imported_category IS NOT NULL)) AND length(completed_directory) BETWEEN 1 AND 1024)),
 seed_ratio_percent INTEGER CHECK(seed_ratio_percent IS NULL OR (implementation='deluge' AND typeof(seed_ratio_percent)='integer' AND seed_ratio_percent BETWEEN 1 AND 100000)),
 utorrent_initial_state TEXT CHECK(utorrent_initial_state IS NULL OR (implementation='utorrent' AND utorrent_initial_state IN ('forced','paused'))),
 use_inactive_seeding_time INTEGER NOT NULL DEFAULT 0 CHECK(use_inactive_seeding_time=0 OR (use_inactive_seeding_time=1 AND implementation='qbittorrent' AND media_type='tv')),
 upload_nzb INTEGER NOT NULL DEFAULT 0 CHECK(upload_nzb=0 OR (upload_nzb=1 AND implementation IN ('sabnzbd','nzbget'))),
 PRIMARY KEY(provider_id,media_type),
 FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
CREATE TRIGGER download_options_scope BEFORE INSERT ON download_scope_options BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND implementation=NEW.implementation)
  OR EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND category=NEW.imported_category COLLATE NOCASE)
  OR EXISTS(SELECT 1 FROM download_scope_options WHERE provider_id=NEW.provider_id AND imported_category=NEW.imported_category COLLATE NOCASE)
 THEN RAISE(ABORT,'conflicting download scope') END;
END;
CREATE TRIGGER download_options_immutable BEFORE UPDATE ON download_scope_options BEGIN
 SELECT RAISE(ABORT,'replace download scope options with the scope');
END;

-- One automatic handoff and at most one current operator intent per receipt.
-- A new manual intent requires a fresh observed command, not a retry of the same request.
CREATE TABLE client_controls (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 candidate_id TEXT NOT NULL REFERENCES rss_candidates(id) ON DELETE CASCADE,
 automatic INTEGER NOT NULL CHECK(automatic IN (0,1)),
 command_id TEXT,
 action TEXT NOT NULL CHECK(action IN ('mark_imported','pause','resume','remove_keep','remove_delete')),
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','running','confirmed','unknown','rejected')),
 CHECK((automatic=1 AND command_id IS NULL AND action='mark_imported') OR (automatic=0 AND command_id IS NOT NULL)),
 UNIQUE(candidate_id,automatic)
);
CREATE INDEX client_controls_ready ON client_controls(status,id);
CREATE TRIGGER client_control_after_import AFTER UPDATE OF status ON download_processing
WHEN OLD.status!='imported' AND NEW.status='imported' BEGIN
 INSERT INTO client_controls(candidate_id,automatic,action)
 SELECT r.id,1,'mark_imported' FROM rss_candidates r
 JOIN providers p ON p.id=r.client_id AND p.revision=r.client_revision AND p.enabled=1
 JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=r.media_type
 LEFT JOIN download_scope_options o ON o.provider_id=s.provider_id AND o.media_type=s.media_type
 WHERE r.id=NEW.candidate_id AND r.status='observed' AND coalesce(s.imported_category,o.imported_category) IS NOT NULL
 ON CONFLICT(candidate_id,automatic) DO NOTHING;
END;
