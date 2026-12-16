-- No request bodies, free-form messages, credentials, paths or external IDs.
-- Event visibility and downloadable application history clear independently.
CREATE TABLE system_events (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 scope TEXT NOT NULL CHECK (scope IN ('tv','movies','system')),
 source TEXT NOT NULL CHECK (source IN ('startup','download','metadata','rss','search','list','health')),
 state TEXT NOT NULL CHECK (state IN ('starting','running','retry_wait','succeeded','failed','cancelled','issue','restored')),
 level TEXT NOT NULL CHECK (level IN ('info','warn','error')),
 recorded_at INTEGER NOT NULL DEFAULT (unixepoch()),
 visible INTEGER NOT NULL DEFAULT 1 CHECK (visible IN (0,1)),
 logged INTEGER NOT NULL DEFAULT 1 CHECK (logged IN (0,1))
);
CREATE TRIGGER system_events_bound AFTER INSERT ON system_events BEGIN
 DELETE FROM system_events WHERE id<=NEW.id-4096;
END;

-- One observation per application startup, never an inferred installation.
CREATE TABLE system_versions (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 version TEXT NOT NULL CHECK (length(version) BETWEEN 1 AND 64 AND version NOT GLOB '*[^0-9.]*'),
 recorded_at INTEGER NOT NULL DEFAULT (unixepoch()),
 logged INTEGER NOT NULL DEFAULT 1 CHECK (logged IN (0,1))
);
CREATE TRIGGER system_versions_bound AFTER INSERT ON system_versions BEGIN
 DELETE FROM system_versions WHERE id<=NEW.id-64;
END;

CREATE TRIGGER system_event_health AFTER INSERT ON health_transitions BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.scope,'health',NEW.kind,CASE WHEN NEW.kind='restored' THEN 'info' WHEN NEW.severity>=3 THEN 'error' ELSE 'warn' END);
END;

CREATE TRIGGER system_event_download AFTER UPDATE OF status ON commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'download',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;

CREATE TRIGGER system_event_rss AFTER UPDATE OF status ON rss_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'rss',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;

CREATE TRIGGER system_event_search AFTER UPDATE OF status ON search_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'search',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;

CREATE TRIGGER system_event_metadata AFTER UPDATE OF status ON metadata_refresh_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'metadata',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;

CREATE TRIGGER system_event_list AFTER UPDATE OF status ON import_list_runs
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'list',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;
