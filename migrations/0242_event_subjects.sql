-- Say what an event was about: the command, the title or connection it worked on, and its code.
-- The subject is a copy, so it stays readable after the command or title is gone.
ALTER TABLE system_events ADD COLUMN command_id TEXT CHECK(command_id IS NULL OR length(command_id)=36);
ALTER TABLE system_events ADD COLUMN subject TEXT CHECK(subject IS NULL OR length(subject) BETWEEN 1 AND 300);
ALTER TABLE system_events ADD COLUMN library_id INTEGER;
ALTER TABLE system_events ADD COLUMN error_code TEXT CHECK(error_code IS NULL OR length(error_code) BETWEEN 1 AND 128);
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
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'download',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,NULL,
 nullif(substr((SELECT name FROM providers WHERE id=NEW.provider_id),1,300),''));
END;
DROP TRIGGER system_event_rss;
CREATE TRIGGER system_event_rss AFTER UPDATE OF status ON rss_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'rss',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,NULL,
 nullif(substr((SELECT name FROM providers WHERE id=NEW.indexer_id),1,300),''));
END;
-- An automatic search that finds nothing has worked. Titles are often not released yet.
DROP TRIGGER system_event_search;
CREATE TRIGGER system_event_search AFTER UPDATE OF status ON search_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'search',NEW.status,CASE NEW.status WHEN 'failed' THEN CASE WHEN NEW.error_code='no_eligible_release' THEN 'info' ELSE 'error' END WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,coalesce(NEW.requested_movie_id,(SELECT series_id FROM episodes WHERE id=NEW.requested_episode_id)),
 nullif(substr(CASE NEW.media_type
  WHEN 'movies' THEN (SELECT d.title||coalesce(' ('||d.year||')','') FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=NEW.requested_movie_id)
  ELSE (SELECT s.title||printf(' S%02dE%02d',e.season,e.number) FROM episodes e JOIN series s ON s.id=e.series_id WHERE e.id=NEW.requested_episode_id) END,1,300),''));
END;
DROP TRIGGER system_event_metadata;
CREATE TRIGGER system_event_metadata AFTER UPDATE OF status ON metadata_refresh_commands
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'metadata',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,coalesce(NEW.movie_id,NEW.series_id),
 nullif(substr(CASE NEW.media_type
  WHEN 'movies' THEN (SELECT d.title||coalesce(' ('||d.year||')','') FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=NEW.movie_id)
  ELSE (SELECT title FROM series WHERE id=NEW.series_id) END,1,300),''));
END;
DROP TRIGGER system_event_list;
CREATE TRIGGER system_event_list AFTER UPDATE OF status ON import_list_runs
WHEN OLD.status<>NEW.status AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled') BEGIN
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'list',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,NULL,
 nullif(substr((SELECT name FROM import_lists WHERE id=NEW.list_id),1,300),''));
END;
