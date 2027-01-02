-- Close download client protocol/options gaps (#900):
-- - Tribler: allow paused start and queue priorities on TV scopes.
-- - rTorrent: allow VeryLow (-2) and Low (-1) priorities.
-- - RQBit: make download_root optional (no mandatory rqbit_roots row).
-- - TorrentBlackhole: persist configurable magnet_file_extension and read_only.
-- - Vuze: allow imported_category in download_scope_options.
-- - Flood, Aria2, DownloadStation: allow custom directory in download_scope_options.
-- - Flood: persist extra_tags, extra_imported_tags, and additional_tags.

DROP TRIGGER provider_scope_shape_insert;
CREATE TRIGGER provider_scope_shape_insert BEFORE INSERT ON provider_scopes
WHEN NOT ((NEW.implementation IN ('torznab','newznab') AND NEW.categories IS NOT NULL AND NEW.anime_categories IS NOT NULL
    AND NEW.category IS NULL AND NEW.imported_category IS NULL AND NEW.recent_priority IS NULL AND NEW.older_priority IS NULL
    AND ((NEW.media_type='movies' AND json_array_length(NEW.categories)>0 AND json_array_length(NEW.anime_categories)=0)
      OR (NEW.media_type='tv' AND json_array_length(NEW.categories)+json_array_length(NEW.anime_categories)>0)))
  OR (NEW.implementation IN ('torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NULL
    AND NEW.imported_category IS NULL AND NEW.recent_priority IS NULL AND NEW.older_priority IS NULL)
  OR (NEW.implementation='qbittorrent' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.recent_priority IN (0,1) AND NEW.older_priority IN (0,1))
  OR (NEW.implementation IN ('usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.category IS NOT NULL AND length(NEW.category) BETWEEN 1 AND 64 AND NEW.category NOT IN ('.','..')
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*' AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IS -100 AND NEW.older_priority IS -100)
  OR (NEW.implementation='nzbvortex' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IN (-100,-1,0,1) AND NEW.older_priority IN (-100,-1,0,1))
  OR (NEW.implementation='sabnzbd' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IN (-100,-2,-1,0,1,2) AND NEW.older_priority IN (-100,-2,-1,0,1,2))
  OR (NEW.implementation IN ('transmission','vuze') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (0,1)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (0,1)
    AND (NEW.category IS NULL OR (typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
      AND NEW.category NOT GLOB '*[^A-Za-z0-9._-]*' AND NEW.category NOT IN ('.','..'))))
  OR (NEW.implementation='nzbget' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (-100,-2,-1,0,1,2)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (-100,-2,-1,0,1,2))
  OR ((NEW.implementation <> 'freebox' OR (NEW.category NOT IN ('.','..') AND NEW.category NOT GLOB '*[^a-z.-]*' AND instr(substr(NEW.category,2),'.')=0))
    AND (NEW.implementation <> 'tribler' OR (NEW.media_type='tv' AND NEW.category NOT IN ('.','..')))
    AND NEW.implementation IN ('deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND ((NEW.implementation='rtorrent' AND NEW.recent_priority IN (-2,-1,0,1)) OR NEW.recent_priority IN (0,1))
    AND typeof(NEW.older_priority)='integer' AND ((NEW.implementation='rtorrent' AND NEW.older_priority IN (-2,-1,0,1)) OR NEW.older_priority IN (0,1))
    AND typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*'))
BEGIN SELECT RAISE(ABORT,'invalid provider scope shape'); END;

DROP TRIGGER provider_scope_shape_update;
CREATE TRIGGER provider_scope_shape_update BEFORE UPDATE ON provider_scopes
WHEN NOT ((NEW.implementation IN ('torznab','newznab') AND NEW.categories IS NOT NULL AND NEW.anime_categories IS NOT NULL
    AND NEW.category IS NULL AND NEW.imported_category IS NULL AND NEW.recent_priority IS NULL AND NEW.older_priority IS NULL
    AND ((NEW.media_type='movies' AND json_array_length(NEW.categories)>0 AND json_array_length(NEW.anime_categories)=0)
      OR (NEW.media_type='tv' AND json_array_length(NEW.categories)+json_array_length(NEW.anime_categories)>0)))
  OR (NEW.implementation IN ('torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NULL
    AND NEW.imported_category IS NULL AND NEW.recent_priority IS NULL AND NEW.older_priority IS NULL)
  OR (NEW.implementation='qbittorrent' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.recent_priority IN (0,1) AND NEW.older_priority IN (0,1))
  OR (NEW.implementation IN ('usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.category IS NOT NULL AND length(NEW.category) BETWEEN 1 AND 64 AND NEW.category NOT IN ('.','..')
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*' AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IS -100 AND NEW.older_priority IS -100)
  OR (NEW.implementation='nzbvortex' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IN (-100,-1,0,1) AND NEW.older_priority IN (-100,-1,0,1))
  OR (NEW.implementation='sabnzbd' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND NEW.recent_priority IN (-100,-2,-1,0,1,2) AND NEW.older_priority IN (-100,-2,-1,0,1,2))
  OR (NEW.implementation IN ('transmission','vuze') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (0,1)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (0,1)
    AND (NEW.category IS NULL OR (typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
      AND NEW.category NOT GLOB '*[^A-Za-z0-9._-]*' AND NEW.category NOT IN ('.','..'))))
  OR (NEW.implementation='nzbget' AND NEW.categories IS NULL AND NEW.anime_categories IS NULL AND NEW.category IS NOT NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (-100,-2,-1,0,1,2)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (-100,-2,-1,0,1,2))
  OR ((NEW.implementation <> 'freebox' OR (NEW.category NOT IN ('.','..') AND NEW.category NOT GLOB '*[^a-z.-]*' AND instr(substr(NEW.category,2),'.')=0))
    AND (NEW.implementation <> 'tribler' OR (NEW.media_type='tv' AND NEW.category NOT IN ('.','..')))
    AND NEW.implementation IN ('deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND ((NEW.implementation='rtorrent' AND NEW.recent_priority IN (-2,-1,0,1)) OR NEW.recent_priority IN (0,1))
    AND typeof(NEW.older_priority)='integer' AND ((NEW.implementation='rtorrent' AND NEW.older_priority IN (-2,-1,0,1)) OR NEW.older_priority IN (0,1))
    AND typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*'))
BEGIN SELECT RAISE(ABORT,'invalid provider scope shape'); END;

DROP TRIGGER rqbit_scope_insert;
CREATE TRIGGER rqbit_scope_insert BEFORE INSERT ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped'))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;
DROP TRIGGER rqbit_scope_update;
CREATE TRIGGER rqbit_scope_update BEFORE UPDATE ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped'))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;

ALTER TABLE blackhole_roots ADD COLUMN magnet_file_extension TEXT NOT NULL DEFAULT '.magnet'
 CHECK(length(magnet_file_extension) BETWEEN 2 AND 16 AND substr(magnet_file_extension,1,1)='.' AND substr(magnet_file_extension,2) NOT GLOB '*[^a-zA-Z0-9]*');
ALTER TABLE blackhole_roots ADD COLUMN read_only INTEGER NOT NULL DEFAULT 1
 CHECK(read_only IN (0,1));

PRAGMA legacy_alter_table=ON;
CREATE TABLE download_scope_options_next (
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL,
 implementation TEXT NOT NULL,
 imported_category TEXT CHECK(imported_category IS NULL OR (implementation IN ('deluge','flood','rtorrent','utorrent','transmission','vuze') AND length(imported_category) BETWEEN 1 AND 64)),
 directory TEXT CHECK(directory IS NULL OR (implementation IN ('deluge','rtorrent','flood','aria2','downloadstation') AND length(directory) BETWEEN 1 AND 1024)),
 completed_directory TEXT CHECK(completed_directory IS NULL OR ((implementation='deluge' OR (implementation='utorrent' AND imported_category IS NOT NULL)) AND length(completed_directory) BETWEEN 1 AND 1024)),
 seed_ratio_percent INTEGER CHECK(seed_ratio_percent IS NULL OR (implementation='deluge' AND typeof(seed_ratio_percent)='integer' AND seed_ratio_percent BETWEEN 1 AND 100000)),
 utorrent_initial_state TEXT CHECK(utorrent_initial_state IS NULL OR (implementation='utorrent' AND utorrent_initial_state IN ('forced','paused'))),
 use_inactive_seeding_time INTEGER NOT NULL DEFAULT 0 CHECK(use_inactive_seeding_time=0 OR (use_inactive_seeding_time=1 AND implementation='qbittorrent' AND media_type='tv')),
 upload_nzb INTEGER NOT NULL DEFAULT 0 CHECK(upload_nzb=0 OR (upload_nzb=1 AND implementation IN ('sabnzbd','nzbget'))),
 station_directory TEXT CHECK(station_directory IS NULL OR (implementation='usenetdownloadstation' AND length(station_directory) BETWEEN 1 AND 1024)),
 PRIMARY KEY(provider_id,media_type),
 FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
INSERT INTO download_scope_options_next(provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory)
 SELECT provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory FROM download_scope_options;
ALTER TABLE download_scope_options RENAME TO download_scope_options_previous;
ALTER TABLE download_scope_options_next RENAME TO download_scope_options;
DROP TABLE download_scope_options_previous;
PRAGMA legacy_alter_table=OFF;

CREATE TRIGGER download_options_scope BEFORE INSERT ON download_scope_options BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND implementation=NEW.implementation)
  OR EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND category=NEW.imported_category COLLATE NOCASE)
  OR EXISTS(SELECT 1 FROM download_scope_options WHERE provider_id=NEW.provider_id AND imported_category=NEW.imported_category COLLATE NOCASE)
 THEN RAISE(ABORT,'conflicting download scope') END;
END;
CREATE TRIGGER download_options_immutable BEFORE UPDATE ON download_scope_options BEGIN
 SELECT RAISE(ABORT,'replace download scope options with the scope');
END;

CREATE TABLE flood_scope_tags (
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL,
 extra_tags TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(extra_tags) AND json_type(extra_tags)='array' AND json_array_length(extra_tags)<=16),
 extra_imported_tags TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(extra_imported_tags) AND json_type(extra_imported_tags)='array' AND json_array_length(extra_imported_tags)<=16),
 additional_tags TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(additional_tags) AND json_type(additional_tags)='array' AND json_array_length(additional_tags)<=7),
 PRIMARY KEY(provider_id,media_type),
 FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
CREATE TRIGGER flood_scope_tags_owner BEFORE INSERT ON flood_scope_tags
WHEN NOT EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND implementation='flood')
BEGIN SELECT RAISE(ABORT,'invalid flood scope tags owner'); END;
CREATE TRIGGER flood_scope_tags_immutable BEFORE UPDATE ON flood_scope_tags
BEGIN SELECT RAISE(ABORT,'replace flood scope tags with the scope'); END;

DROP TRIGGER rss_identity_closed;
CREATE TRIGGER rss_identity_closed BEFORE UPDATE OF status,submission_identity_json ON rss_candidates
WHEN NEW.status='prepared' AND (
 json_type(NEW.submission_identity_json,'$.version') IS NOT 'integer'
 OR json_extract(NEW.submission_identity_json,'$.version') NOT IN (1,2)
 OR (json_extract(NEW.submission_identity_json,'$.version')=1 AND (
   (SELECT count(*) FROM json_each(NEW.submission_identity_json)) NOT BETWEEN 5 AND 8
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json) WHERE key NOT IN ('version','target','hashes','settings_fingerprint','payload_sha256','freebox_first','freebox_stop_ratio','tribler_first'))
 ))
 OR (json_extract(NEW.submission_identity_json,'$.version')=2 AND (
   (SELECT count(*) FROM json_each(NEW.submission_identity_json)) NOT BETWEEN 7 AND 10
   OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json) WHERE key NOT IN ('version','target','series_id','episode_ids','hashes','settings_fingerprint','payload_sha256','freebox_first','freebox_stop_ratio','tribler_first'))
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
 OR (json_type(NEW.submission_identity_json,'$.tribler_first') IS NOT NULL AND json_type(NEW.submission_identity_json,'$.tribler_first') NOT IN ('true','false'))
)
BEGIN SELECT RAISE(ABORT,'submission identity must contain only validated receipt facts'); END;
