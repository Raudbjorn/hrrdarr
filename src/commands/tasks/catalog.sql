-- The real recurrence belongs to the respective worker. A null due time
-- distinguishes a pass in progress or a schedule waiting for its first tick.
WITH tasks(task,name,media,seconds,due,last,result,version) AS (
    SELECT 'backup','Backup',NULL,interval_days*86400,next_backup_at,NULL,NULL,CAST(revision AS TEXT) FROM backup_settings
    UNION ALL SELECT 'diagnostic','Diagnostic delay (4 seconds)',NULL,0,NULL,NULL,NULL,''
    UNION ALL SELECT 'health','Health check',NULL,?4,nullif(next_scheduled_at,0),last_batch_completed_at,schedule_error,epoch FROM health_lifecycle
    UNION ALL SELECT task, CASE task WHEN 'housekeeping' THEN 'Housekeeping'
            WHEN 'trim-commands' THEN 'Trim commands' ELSE 'Clear expired cache' END,
        NULL,CASE task WHEN 'housekeeping' THEN ?5 ELSE ?6 END,next_run_at,last_run_at,last_result,coalesce(last_id,'')
        FROM maintenance_schedules
    UNION ALL SELECT 'collections','Refresh collections','movies',?7,
        CASE WHEN EXISTS(SELECT 1 FROM movie_collections WHERE tmdb_id IS NOT NULL)
          THEN (SELECT max(completed_at)+?7 FROM collection_refresh_commands WHERE collection_id IS NULL AND started_at IS NOT NULL) END,NULL,NULL,''
    UNION ALL SELECT 'metadata-'||media_type,CASE media_type WHEN 'tv' THEN 'Refresh series' ELSE 'Refresh movies' END,
        media_type,interval_seconds,CASE WHEN run_id IS NULL THEN next_run_at END,started_at,last_result,'' FROM library_refresh_schedules
    UNION ALL SELECT 'recycle-'||media_type,'Clean recycle bin ('||cleanup_days||' days)',media_type,?8,next_cleanup_at,
        NULL,NULL,CAST(revision AS TEXT) FROM recycle_bin_settings WHERE path IS NOT NULL AND cleanup_days>0
    UNION ALL SELECT 'scene-'||r.series_id,'Scene mapping - '||substr(s.title,1,120),'tv',?9,
        CASE WHEN r.running=0 THEN r.next_run_at END,r.started_at,r.outcome,r.revision
        FROM scene_refresh_schedules r JOIN series s ON s.id=r.series_id WHERE r.tvdb_id IS NOT NULL
    UNION ALL SELECT 'downloads-'||s.media_type||'-'||s.provider_id,'Refresh downloads - '||p.name,
        s.media_type,s.interval_seconds,s.next_run_at,s.last_run_at,s.error_code,s.revision||'-'||s.provider_revision
        FROM download_refresh_schedules s JOIN providers p ON p.id=s.provider_id WHERE s.enabled=1
    UNION ALL SELECT 'rss-'||s.id,'RSS sync - '||i.name||' / '||coalesce(d.name,'default client'),
        s.media_type,s.interval_seconds,s.next_run_at,s.last_run_at,s.error_code,
        s.revision||'-'||s.indexer_revision||'-'||coalesce(s.client_revision,'')
        FROM rss_schedules s JOIN providers i ON i.id=s.indexer_id LEFT JOIN providers d ON d.id=s.client_id WHERE s.enabled=1
    UNION ALL SELECT 'lists','Check import lists',NULL,300,nullif(next_run_at,0),NULL,NULL,'' FROM import_list_schedule
    UNION ALL SELECT 'list-'||id,'Sync import list - '||name,media_type,interval_minutes*60,
        CASE WHEN last_error IS NULL THEN last_sync_at+interval_minutes*60
             WHEN last_error<>?10 THEN last_sync_at+min(interval_minutes*60,?11) END,
        last_sync_at,last_error,CAST(revision AS TEXT) FROM import_lists WHERE enabled=1
    UNION ALL SELECT 'releases','Check for updates',NULL,?12,
        (SELECT next_run_at FROM release_check_runs ORDER BY rowid DESC LIMIT 1),NULL,NULL,'' WHERE ?13
), selected AS (
    SELECT * FROM tasks WHERE ?1 IS NULL OR task=?1 ORDER BY task LIMIT ?2 OFFSET ?3
)
SELECT selected.*,totals.n FROM (SELECT count(*) AS n FROM tasks) totals
LEFT JOIN selected ON true ORDER BY selected.task
