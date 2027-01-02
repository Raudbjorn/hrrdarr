-- Extend per-indexer policy CHECK constraints on provider_scopes to all 12 indexers
-- (9 non-Znab trackers and torrentrss), widen indexer_status triggers to torrentrss,
-- and persist optional TorrentRss parser hints (parse_seeders_in_description, size_element_name).

PRAGMA legacy_alter_table=ON;

CREATE TABLE provider_scopes_next (
    provider_id TEXT NOT NULL,
    implementation TEXT NOT NULL,
    media_type TEXT NOT NULL CHECK (media_type IN ('tv','movies')),
    categories TEXT CHECK (categories IS NULL OR (length(CAST(categories AS BLOB))<=4096 AND json_valid(categories) AND json_type(categories)='array' AND json_array_length(categories)<=64)),
    anime_categories TEXT CHECK (anime_categories IS NULL OR (length(CAST(anime_categories AS BLOB))<=4096 AND json_valid(anime_categories) AND json_type(anime_categories)='array' AND json_array_length(anime_categories)<=64)),
    category TEXT CHECK (category IS NULL OR (length(trim(category))>0 AND length(CAST(category AS BLOB))<=64)),
    imported_category TEXT CHECK (imported_category IS NULL OR (length(trim(imported_category))>0 AND length(CAST(imported_category AS BLOB))<=64)),
    recent_priority INTEGER CHECK (recent_priority IS NULL OR (typeof(recent_priority)='integer' AND recent_priority BETWEEN -100 AND 2)),
    older_priority INTEGER CHECK (older_priority IS NULL OR (typeof(older_priority)='integer' AND older_priority BETWEEN -100 AND 2)),
    anime_standard_format_search INTEGER,
    remove_year INTEGER,
    initial_state TEXT,
    content_layout TEXT,
    sequential_order INTEGER,
    first_last_first INTEGER,
    add_tags INTEGER,
    enable_rss INTEGER NOT NULL DEFAULT 1 CHECK(typeof(enable_rss)='integer' AND enable_rss IN (0,1)),
    enable_automatic_search INTEGER NOT NULL DEFAULT 1 CHECK(typeof(enable_automatic_search)='integer' AND enable_automatic_search IN (0,1)),
    enable_interactive_search INTEGER NOT NULL DEFAULT 1 CHECK(typeof(enable_interactive_search)='integer' AND enable_interactive_search IN (0,1)),
    download_client_id TEXT DEFAULT NULL CHECK (
        download_client_id IS NULL OR (
            implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')
            AND typeof(download_client_id)='text'
            AND length(download_client_id)=36
            AND length(CAST(download_client_id AS BLOB))=36
            AND instr(download_client_id,char(0))=0
            AND substr(download_client_id,9,1)='-'
            AND substr(download_client_id,14,1)='-'
            AND substr(download_client_id,19,1)='-'
            AND substr(download_client_id,24,1)='-'
            AND length(replace(download_client_id,'-',''))=32
            AND replace(download_client_id,'-','') NOT GLOB '*[^0-9a-f]*'
        )
    ),
    minimum_seeders INTEGER DEFAULT NULL CHECK (
        minimum_seeders IS NULL OR (implementation='torrentrss' AND typeof(minimum_seeders)='integer' AND minimum_seeders BETWEEN 0 AND 1000000)
    ),
    multi_languages TEXT NOT NULL DEFAULT '[]'
        CHECK(json_valid(multi_languages) AND json_type(multi_languages)='array' AND json_array_length(multi_languages)<=58 AND (implementation IN ('newznab','torznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') OR multi_languages='[]')),
    fail_downloads TEXT NOT NULL DEFAULT '[]'
        CHECK(json_valid(fail_downloads) AND json_type(fail_downloads)='array' AND json_array_length(fail_downloads)<=3 AND (implementation IN ('newznab','torznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') OR fail_downloads='[]')),
    reject_blocklisted_hashes INTEGER NOT NULL DEFAULT 0
        CHECK(reject_blocklisted_hashes=0 OR (implementation IN ('torznab','torrentrss','nyaa','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND reject_blocklisted_hashes=1)),
    reject_blocked_extensions INTEGER NOT NULL DEFAULT 0
        CHECK(reject_blocked_extensions=0 OR (implementation IN ('torznab','torrentrss','nyaa','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND media_type='tv' AND reject_blocked_extensions=1)),
    PRIMARY KEY(provider_id,media_type),
    FOREIGN KEY(provider_id,implementation) REFERENCES providers(id,implementation) ON DELETE CASCADE
);

INSERT INTO provider_scopes_next(
    provider_id,implementation,media_type,categories,anime_categories,category,imported_category,
    recent_priority,older_priority,anime_standard_format_search,remove_year,initial_state,
    content_layout,sequential_order,first_last_first,add_tags,enable_rss,enable_automatic_search,
    enable_interactive_search,download_client_id,minimum_seeders,multi_languages,fail_downloads,
    reject_blocklisted_hashes,reject_blocked_extensions
)
SELECT
    provider_id,implementation,media_type,categories,anime_categories,category,imported_category,
    recent_priority,older_priority,anime_standard_format_search,remove_year,initial_state,
    content_layout,sequential_order,first_last_first,add_tags,enable_rss,enable_automatic_search,
    enable_interactive_search,download_client_id,minimum_seeders,multi_languages,fail_downloads,
    reject_blocklisted_hashes,reject_blocked_extensions
FROM provider_scopes;

ALTER TABLE provider_scopes RENAME TO provider_scopes_previous;
ALTER TABLE provider_scopes_next RENAME TO provider_scopes;
DROP TABLE provider_scopes_previous;

PRAGMA legacy_alter_table=OFF;

CREATE UNIQUE INDEX provider_blackhole_folders ON provider_scopes(provider_id,category COLLATE NOCASE)
 WHERE implementation IN ('torrentblackhole','usenetblackhole');
CREATE UNIQUE INDEX provider_client_categories ON provider_scopes(provider_id,category) WHERE implementation='qbittorrent';
CREATE UNIQUE INDEX provider_label_categories ON provider_scopes(provider_id,lower(category)) WHERE implementation IN ('deluge','rtorrent','utorrent','flood','aria2','downloadstation');
CREATE UNIQUE INDEX provider_nzb_destinations ON provider_scopes(provider_id,lower(category)) WHERE implementation='usenetdownloadstation';
CREATE UNIQUE INDEX provider_nzbget_categories ON provider_scopes(provider_id,lower(category)) WHERE implementation='nzbget';
CREATE UNIQUE INDEX provider_pneumatic_folders ON provider_scopes(provider_id,category COLLATE NOCASE)
 WHERE implementation='pneumatic';
CREATE UNIQUE INDEX provider_rqbit_labels ON provider_scopes(provider_id,lower(category)) WHERE implementation='rqbit';
CREATE UNIQUE INDEX provider_torrent_labels ON provider_scopes(provider_id,lower(category)) WHERE implementation IN ('transmission','vuze') AND category IS NOT NULL;
CREATE UNIQUE INDEX provider_usenet_categories ON provider_scopes(provider_id,lower(category)) WHERE implementation='sabnzbd';
CREATE UNIQUE INDEX provider_vortex_groups ON provider_scopes(provider_id,lower(category)) WHERE implementation='nzbvortex';

CREATE TRIGGER directory_client_category_insert BEFORE INSERT ON provider_scopes
WHEN NEW.implementation IN ('aria2','downloadstation') AND NEW.category IN ('.','..')
BEGIN SELECT RAISE(ABORT,'invalid directory client category'); END;

CREATE TRIGGER directory_client_category_update BEFORE UPDATE ON provider_scopes
WHEN NEW.implementation IN ('aria2','downloadstation') AND NEW.category IN ('.','..')
BEGIN SELECT RAISE(ABORT,'invalid directory client category'); END;

CREATE TRIGGER download_client_scope_capacity_insert
BEFORE INSERT ON provider_scopes
WHEN EXISTS (
    SELECT 1
    FROM provider_implementations
    WHERE implementation = NEW.implementation
      AND kind = 'download_client'
)
AND (
    SELECT count(*)
    FROM provider_scopes s
    JOIN provider_implementations r ON r.implementation = s.implementation
    WHERE r.kind = 'download_client'
      AND s.media_type = NEW.media_type
      AND s.provider_id <> NEW.provider_id
) >= 128
BEGIN
    SELECT RAISE(ABORT, 'download_client_capacity');
END;

CREATE TRIGGER download_client_scope_capacity_update
BEFORE UPDATE OF implementation, media_type, provider_id ON provider_scopes
WHEN EXISTS (
    SELECT 1
    FROM provider_implementations
    WHERE implementation = NEW.implementation
      AND kind = 'download_client'
)
AND (
    NEW.media_type IS NOT OLD.media_type
    OR NEW.implementation IS NOT OLD.implementation
    OR NEW.provider_id IS NOT OLD.provider_id
)
AND (
    SELECT count(*)
    FROM provider_scopes s
    JOIN provider_implementations r ON r.implementation = s.implementation
    WHERE r.kind = 'download_client'
      AND s.media_type = NEW.media_type
      AND NOT (s.provider_id = OLD.provider_id AND s.media_type = OLD.media_type)
) >= 128
BEGIN
    SELECT RAISE(ABORT, 'download_client_capacity');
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

CREATE TRIGGER processing_scope_delete AFTER DELETE ON provider_scopes BEGIN
 UPDATE download_processing_policies SET enabled=0,revision=revision+1 WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type;
END;

CREATE TRIGGER processing_scope_insert AFTER INSERT ON provider_scopes BEGIN
 UPDATE download_processing_policies SET enabled=0,revision=revision+1 WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type;
END;

CREATE TRIGGER processing_scope_update AFTER UPDATE ON provider_scopes BEGIN
 UPDATE download_processing_policies SET enabled=0,revision=revision+1 WHERE (provider_id=OLD.provider_id AND media_type=OLD.media_type) OR (provider_id=NEW.provider_id AND media_type=NEW.media_type);
END;

CREATE TRIGGER provider_categories_insert BEFORE INSERT ON provider_scopes
WHEN EXISTS(SELECT 1 FROM json_each(NEW.categories) WHERE type!='integer' OR value<=0 OR value>2147483647)
 OR EXISTS(SELECT 1 FROM json_each(NEW.anime_categories) WHERE type!='integer' OR value<=0 OR value>2147483647)
 OR (SELECT count(*) FROM json_each(NEW.categories))!=(SELECT count(DISTINCT value) FROM json_each(NEW.categories))
 OR (SELECT count(*) FROM json_each(NEW.anime_categories))!=(SELECT count(DISTINCT value) FROM json_each(NEW.anime_categories))
BEGIN SELECT RAISE(ABORT,'invalid provider category IDs'); END;

CREATE TRIGGER provider_categories_update BEFORE UPDATE OF categories,anime_categories ON provider_scopes
WHEN EXISTS(SELECT 1 FROM json_each(NEW.categories) WHERE type!='integer' OR value<=0 OR value>2147483647)
 OR EXISTS(SELECT 1 FROM json_each(NEW.anime_categories) WHERE type!='integer' OR value<=0 OR value>2147483647)
 OR (SELECT count(*) FROM json_each(NEW.categories))!=(SELECT count(DISTINCT value) FROM json_each(NEW.categories))
 OR (SELECT count(*) FROM json_each(NEW.anime_categories))!=(SELECT count(DISTINCT value) FROM json_each(NEW.anime_categories))
BEGIN SELECT RAISE(ABORT,'invalid provider category IDs'); END;

CREATE TRIGGER provider_client_options_insert BEFORE INSERT ON provider_scopes
WHEN NOT ((NEW.implementation='qbittorrent'
 AND typeof(NEW.initial_state)='text' AND NEW.initial_state IN ('started','stopped','forced')
 AND typeof(NEW.content_layout)='text' AND NEW.content_layout IN ('default','original','subfolder')
 AND typeof(NEW.sequential_order)='integer' AND NEW.sequential_order IN (0,1)
 AND typeof(NEW.first_last_first)='integer' AND NEW.first_last_first IN (0,1)
 AND typeof(NEW.add_tags)='integer' AND NEW.add_tags IN (0,1) AND (NEW.media_type='tv' OR NEW.add_tags=0))
 OR (NEW.implementation IN ('transmission','vuze','nzbget','deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox')
 AND typeof(NEW.initial_state)='text' AND NEW.initial_state IN ('started','stopped')
 AND NEW.content_layout IS NULL AND NEW.sequential_order IS NULL AND NEW.first_last_first IS NULL AND NEW.add_tags IS NULL)
 OR (NEW.implementation IN ('torznab','newznab','sabnzbd','nzbvortex','usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.initial_state IS NULL AND NEW.content_layout IS NULL
 AND NEW.sequential_order IS NULL AND NEW.first_last_first IS NULL AND NEW.add_tags IS NULL))
BEGIN SELECT RAISE(ABORT,'invalid client scope options'); END;

CREATE TRIGGER provider_client_options_update BEFORE UPDATE ON provider_scopes
WHEN NOT ((NEW.implementation='qbittorrent'
 AND typeof(NEW.initial_state)='text' AND NEW.initial_state IN ('started','stopped','forced')
 AND typeof(NEW.content_layout)='text' AND NEW.content_layout IN ('default','original','subfolder')
 AND typeof(NEW.sequential_order)='integer' AND NEW.sequential_order IN (0,1)
 AND typeof(NEW.first_last_first)='integer' AND NEW.first_last_first IN (0,1)
 AND typeof(NEW.add_tags)='integer' AND NEW.add_tags IN (0,1) AND (NEW.media_type='tv' OR NEW.add_tags=0))
 OR (NEW.implementation IN ('transmission','vuze','nzbget','deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox')
 AND typeof(NEW.initial_state)='text' AND NEW.initial_state IN ('started','stopped')
 AND NEW.content_layout IS NULL AND NEW.sequential_order IS NULL AND NEW.first_last_first IS NULL AND NEW.add_tags IS NULL)
 OR (NEW.implementation IN ('torznab','newznab','sabnzbd','nzbvortex','usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.initial_state IS NULL AND NEW.content_layout IS NULL
 AND NEW.sequential_order IS NULL AND NEW.first_last_first IS NULL AND NEW.add_tags IS NULL))
BEGIN SELECT RAISE(ABORT,'invalid client scope options'); END;

CREATE TRIGGER provider_client_ownership_insert BEFORE INSERT ON provider_scopes
WHEN NEW.implementation='qbittorrent' AND EXISTS (
 SELECT 1 FROM provider_scopes s,
 json_each(json_array(s.category,s.imported_category)) existing,
 json_each(json_array(NEW.category,NEW.imported_category)) proposed
 WHERE s.provider_id=NEW.provider_id AND s.media_type!=NEW.media_type AND s.implementation='qbittorrent'
 AND existing.value IS NOT NULL AND proposed.value IS NOT NULL
 AND (existing.value=proposed.value
 OR substr(existing.value,1,length(proposed.value)+1)=proposed.value||'/'
 OR substr(proposed.value,1,length(existing.value)+1)=existing.value||'/'))
BEGIN SELECT RAISE(ABORT,'conflicting client category ownership'); END;

CREATE TRIGGER provider_client_ownership_update BEFORE UPDATE ON provider_scopes
WHEN NEW.implementation='qbittorrent' AND EXISTS (
 SELECT 1 FROM provider_scopes s,
 json_each(json_array(s.category,s.imported_category)) existing,
 json_each(json_array(NEW.category,NEW.imported_category)) proposed
 WHERE s.provider_id=NEW.provider_id AND s.media_type!=NEW.media_type AND s.implementation='qbittorrent'
 AND existing.value IS NOT NULL AND proposed.value IS NOT NULL
 AND (existing.value=proposed.value
 OR substr(existing.value,1,length(proposed.value)+1)=proposed.value||'/'
 OR substr(proposed.value,1,length(existing.value)+1)=existing.value||'/'))
BEGIN SELECT RAISE(ABORT,'conflicting client category ownership'); END;

CREATE TRIGGER provider_scope_delete_invalidates_test AFTER DELETE ON provider_scopes
BEGIN DELETE FROM provider_tests WHERE provider_id=OLD.provider_id; END;

CREATE TRIGGER provider_scope_directory_category BEFORE UPDATE OF category ON provider_scopes
WHEN NEW.category IS NOT NULL AND EXISTS(SELECT 1 FROM provider_scope_directories WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type)
BEGIN SELECT RAISE(ABORT,'a scope cannot have both a category and a directory'); END;

CREATE TRIGGER provider_scope_insert_invalidates_test AFTER INSERT ON provider_scopes
BEGIN DELETE FROM provider_tests WHERE provider_id=NEW.provider_id; END;

CREATE TRIGGER provider_scope_options_insert BEFORE INSERT ON provider_scopes
WHEN NOT ((NEW.implementation IN ('torznab','newznab') AND NEW.media_type='tv'
    AND typeof(NEW.anime_standard_format_search)='integer' AND NEW.anime_standard_format_search IN (0,1) AND NEW.remove_year IS NULL)
 OR (NEW.implementation IN ('torznab','newznab') AND NEW.media_type='movies'
    AND typeof(NEW.remove_year)='integer' AND NEW.remove_year IN (0,1) AND NEW.anime_standard_format_search IS NULL)
 OR (NEW.implementation IN ('qbittorrent','sabnzbd','nzbvortex','usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic','transmission','vuze','nzbget','deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL)
 OR (NEW.implementation IN ('torrentrss','iptorrents','torrentleech') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL
    AND NEW.enable_automatic_search=0 AND NEW.enable_interactive_search=0)
 OR (NEW.implementation IN ('nyaa','fanzub','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL))
BEGIN SELECT RAISE(ABORT,'invalid indexer scope options'); END;

CREATE TRIGGER provider_scope_options_update BEFORE UPDATE ON provider_scopes
WHEN NOT ((NEW.implementation IN ('torznab','newznab') AND NEW.media_type='tv'
    AND typeof(NEW.anime_standard_format_search)='integer' AND NEW.anime_standard_format_search IN (0,1) AND NEW.remove_year IS NULL)
 OR (NEW.implementation IN ('torznab','newznab') AND NEW.media_type='movies'
    AND typeof(NEW.remove_year)='integer' AND NEW.remove_year IN (0,1) AND NEW.anime_standard_format_search IS NULL)
 OR (NEW.implementation IN ('qbittorrent','sabnzbd','nzbvortex','usenetdownloadstation','torrentblackhole','usenetblackhole','pneumatic','transmission','vuze','nzbget','deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL)
 OR (NEW.implementation IN ('torrentrss','iptorrents','torrentleech') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL
    AND NEW.enable_automatic_search=0 AND NEW.enable_interactive_search=0)
 OR (NEW.implementation IN ('nyaa','fanzub','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND NEW.anime_standard_format_search IS NULL AND NEW.remove_year IS NULL))
BEGIN SELECT RAISE(ABORT,'invalid indexer scope options'); END;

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
    AND (NEW.implementation <> 'tribler' OR (NEW.media_type='tv' AND NEW.recent_priority=0 AND NEW.older_priority=0 AND NEW.initial_state='started' AND NEW.category NOT IN ('.','..'))) AND NEW.implementation IN ('deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (0,1)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (0,1)
    AND typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*'))
BEGIN SELECT RAISE(ABORT,'invalid provider scope shape'); END;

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
    AND (NEW.implementation <> 'tribler' OR (NEW.media_type='tv' AND NEW.recent_priority=0 AND NEW.older_priority=0 AND NEW.initial_state='started' AND NEW.category NOT IN ('.','..'))) AND NEW.implementation IN ('deluge','rtorrent','utorrent','flood','aria2','downloadstation','rqbit','hadouken','tribler','freebox') AND NEW.categories IS NULL AND NEW.anime_categories IS NULL
    AND NEW.imported_category IS NULL AND NEW.download_client_id IS NULL
    AND typeof(NEW.recent_priority)='integer' AND NEW.recent_priority IN (0,1)
    AND typeof(NEW.older_priority)='integer' AND NEW.older_priority IN (0,1)
    AND typeof(NEW.category)='text' AND length(NEW.category) BETWEEN 1 AND 64
    AND NEW.category NOT GLOB '*[^a-z0-9._-]*'))
BEGIN SELECT RAISE(ABORT,'invalid provider scope shape'); END;

CREATE TRIGGER provider_scope_update_invalidates_test AFTER UPDATE ON provider_scopes
BEGIN DELETE FROM provider_tests WHERE provider_id=OLD.provider_id OR provider_id=NEW.provider_id; END;

CREATE TRIGGER refresh_scope_delete AFTER DELETE ON provider_scopes
BEGIN
 UPDATE download_refresh_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE provider_id=OLD.provider_id AND media_type=OLD.media_type;
END;

CREATE TRIGGER refresh_scope_insert AFTER INSERT ON provider_scopes
BEGIN
 DELETE FROM download_refresh_snapshots WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type;
 UPDATE download_refresh_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type;
END;

CREATE TRIGGER refresh_scope_update AFTER UPDATE ON provider_scopes
BEGIN
 DELETE FROM download_refresh_snapshots WHERE (provider_id=OLD.provider_id AND media_type=OLD.media_type) OR (provider_id=NEW.provider_id AND media_type=NEW.media_type);
 UPDATE download_refresh_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE (provider_id=OLD.provider_id AND media_type=OLD.media_type) OR (provider_id=NEW.provider_id AND media_type=NEW.media_type);
END;

CREATE TRIGGER rqbit_scope_insert BEFORE INSERT ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped') OR NOT EXISTS(SELECT 1 FROM rqbit_roots WHERE provider_id=NEW.provider_id))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;

CREATE TRIGGER rqbit_scope_update BEFORE UPDATE ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped') OR NOT EXISTS(SELECT 1 FROM rqbit_roots WHERE provider_id=NEW.provider_id))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;

CREATE TRIGGER rss_scope_delete AFTER DELETE ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=OLD.provider_id OR client_id=OLD.provider_id) AND media_type=OLD.media_type;
END;

CREATE TRIGGER rss_scope_insert AFTER INSERT ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=NEW.provider_id OR client_id=NEW.provider_id) AND media_type=NEW.media_type;
END;

CREATE TRIGGER rss_scope_update AFTER UPDATE ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=NEW.provider_id OR client_id=NEW.provider_id) AND media_type=NEW.media_type;
END;

DROP TRIGGER indexer_status_insert;
CREATE TRIGGER indexer_status_insert BEFORE INSERT ON indexer_status BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND p.revision=NEW.config_revision AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'invalid indexer status owner') END;
END;

DROP TRIGGER indexer_status_update;
CREATE TRIGGER indexer_status_update BEFORE UPDATE ON indexer_status BEGIN
 SELECT CASE WHEN NEW.provider_id IS NOT OLD.provider_id OR NEW.media_type IS NOT OLD.media_type THEN RAISE(ABORT,'indexer status identity is immutable') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND p.revision=NEW.config_revision AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'invalid indexer status owner') END;
END;

ALTER TABLE indexer_release_options ADD COLUMN parse_seeders_in_description INTEGER NOT NULL DEFAULT 0
    CHECK (parse_seeders_in_description=0 OR (implementation='torrentrss' AND parse_seeders_in_description=1));
ALTER TABLE indexer_release_options ADD COLUMN size_element_name TEXT DEFAULT NULL
    CHECK (size_element_name IS NULL OR (implementation='torrentrss' AND typeof(size_element_name)='text' AND length(CAST(size_element_name AS BLOB)) BETWEEN 1 AND 64 AND instr(size_element_name,char(0))=0));
