-- One warning per retained snapshot, independent of command filters and history pruning.
CREATE TABLE queue_refresh_failures (
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL,
 failed_at INTEGER NOT NULL CHECK(failed_at BETWEEN 0 AND 9007199254740991),
 error_code TEXT NOT NULL CHECK(length(error_code) BETWEEN 1 AND 64),
 PRIMARY KEY(provider_id,media_type),
 FOREIGN KEY(provider_id,media_type) REFERENCES download_refresh_snapshots(provider_id,media_type) ON DELETE CASCADE
) STRICT;
-- Older attempts lack subsecond ordering. Only carry forward unambiguously later terminal failures.
INSERT INTO queue_refresh_failures
 SELECT c.provider_id,c.media_type,c.completed_at,c.error_code
 FROM commands c JOIN download_refresh_snapshots s USING(provider_id,media_type,provider_revision)
 WHERE c.status='failed' AND c.completed_at>s.observed_at
 ORDER BY c.completed_at,c.rowid
 ON CONFLICT(provider_id,media_type) DO UPDATE SET failed_at=excluded.failed_at,error_code=excluded.error_code;
CREATE TRIGGER queue_refresh_failure AFTER UPDATE OF status ON commands
 WHEN NEW.status IN ('failed','retry_wait') AND OLD.status!=NEW.status
BEGIN
 INSERT INTO queue_refresh_failures
 SELECT provider_id,media_type,coalesce(NEW.completed_at,unixepoch()),NEW.error_code
 FROM download_refresh_snapshots
 WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND provider_revision=NEW.provider_revision
 ON CONFLICT(provider_id,media_type) DO UPDATE SET failed_at=excluded.failed_at,error_code=excluded.error_code;
END;
CREATE TRIGGER queue_refresh_recovered AFTER UPDATE OF observed_at ON download_refresh_snapshots
BEGIN
 DELETE FROM queue_refresh_failures WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type;
END;
