-- Editing a provider starts a revision, which ends the authority of its RSS schedules. The worker
-- renews the ones an edit switched off. A schedule that somebody paused must stay recognisable, so
-- an edit no longer marks it.
-- Until now an edit marked paused schedules too. The marks already stored therefore do not show which
-- schedules somebody paused: they all stay off, and the health check reports them.
UPDATE rss_schedules SET error_code=NULL WHERE enabled=0 AND error_code='provider_changed';
-- The interval of schedules the worker adds, where V3 set one. 0 turns RSS sync off.
CREATE TABLE rss_sync_defaults(
 media_type TEXT PRIMARY KEY NOT NULL CHECK(media_type IN ('tv','movies')),
 interval_seconds INTEGER NOT NULL CHECK(typeof(interval_seconds)='integer' AND (interval_seconds=0 OR interval_seconds BETWEEN 60 AND 86400))
) WITHOUT ROWID;
DROP TRIGGER rss_provider_changed;
CREATE TRIGGER rss_provider_changed AFTER UPDATE ON providers BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=OLD.id OR client_id=OLD.id);
END;
DROP TRIGGER rss_scope_insert;
CREATE TRIGGER rss_scope_insert AFTER INSERT ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=NEW.provider_id OR client_id=NEW.provider_id) AND media_type=NEW.media_type;
END;
DROP TRIGGER rss_scope_update;
CREATE TRIGGER rss_scope_update AFTER UPDATE ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=NEW.provider_id OR client_id=NEW.provider_id) AND media_type=NEW.media_type;
END;
DROP TRIGGER rss_scope_delete;
CREATE TRIGGER rss_scope_delete AFTER DELETE ON provider_scopes BEGIN
 UPDATE rss_schedules SET enabled=0,error_code='provider_changed',revision=min(revision+1,9007199254740991) WHERE enabled=1 AND (indexer_id=OLD.provider_id OR client_id=OLD.provider_id) AND media_type=OLD.media_type;
END;
