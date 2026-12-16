-- V3 can request a diagnostic only. Native cleanup consent is independent.
CREATE TABLE v3_import_list_settings (
    media_type TEXT PRIMARY KEY REFERENCES list_cleanup_domains(media_type),
    level TEXT NOT NULL DEFAULT 'disabled' CHECK(level IN ('disabled','logOnly')),
    tag_id INTEGER REFERENCES tags(id) ON DELETE SET NULL,
    CHECK(tag_id IS NULL OR (media_type='tv' AND tag_id BETWEEN 1 AND 2147483647)),
    FOREIGN KEY(tag_id,media_type) REFERENCES tags(id,media_type)
) STRICT;
INSERT INTO v3_import_list_settings(media_type) VALUES('tv'),('movies');

-- Retain just the aggregate in the bounded event log. No titles, paths or IDs.
ALTER TABLE system_events ADD COLUMN list_missing_count INTEGER
    CHECK(list_missing_count IS NULL OR (source='list' AND state='issue' AND list_missing_count>0));

-- Only a successful generation with a fresh, complete domain union advances
-- this counter. A failed or capped feed cannot produce an absence report.
CREATE TRIGGER v3_import_list_report AFTER UPDATE OF generation ON list_cleanup_domains
WHEN NEW.generation>OLD.generation AND NEW.reason='complete'
    AND EXISTS(SELECT 1 FROM v3_import_list_settings WHERE media_type=NEW.media_type AND level='logOnly')
    AND NOT EXISTS(SELECT 1 FROM list_cleanup_policies WHERE media_type=NEW.media_type)
BEGIN
    INSERT INTO system_events(scope,source,state,level,list_missing_count)
    SELECT NEW.media_type,'list','issue','info',count(*)
    FROM (
        SELECT tvdb_id AS external_id FROM series WHERE NEW.media_type='tv'
        UNION ALL
        SELECT t.tmdb_id FROM movies m JOIN movie_metadata t ON t.id=m.metadata_id WHERE NEW.media_type='movies'
    ) library
    WHERE external_id IS NOT NULL AND external_id NOT IN (
        SELECT j.value FROM list_cleanup_runs r, json_each(r.members) j
        WHERE r.media_type=NEW.media_type AND r.epoch=NEW.epoch AND r.generation=NEW.generation AND r.ready=1
    )
    HAVING count(*)>0;
END;
