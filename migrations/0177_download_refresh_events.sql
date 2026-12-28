-- Keep manual activity, failures, retries, cancellations and recovery in the bounded event log.
DROP TRIGGER system_event_download;
CREATE TRIGGER system_event_download AFTER UPDATE OF status ON commands
WHEN OLD.status<>NEW.status AND (
 NEW.origin!='automatic' OR NEW.manual_bypass=1 OR NEW.status IN ('retry_wait','failed','cancelled')
 OR (NEW.status='succeeded' AND (
   NEW.attempts>1 OR (
     -- One active refresh per scope. The system_download_runs index orders ties by insertion.
     SELECT status FROM commands
     WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type
       AND provider_revision=NEW.provider_revision AND rowid<NEW.rowid
       AND status IN ('failed','succeeded')
     ORDER BY rowid DESC LIMIT 1
   )='failed'
 ))
) BEGIN
 INSERT INTO system_events(scope,source,state,level)
 VALUES (NEW.media_type,'download',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END);
END;
