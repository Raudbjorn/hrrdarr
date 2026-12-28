-- A replaced episode file keeps its row at its recovery path. These triggers froze that path for good,
-- so renaming or moving the series folder failed after the folder itself had moved (#415). Once every
-- import that replaced the file is complete, its row may follow the folder: the series already has its
-- new path, and the part of the file's path below the series folder does not change.
DROP TRIGGER replaced_episode_file_path;
CREATE TRIGGER replaced_episode_file_path BEFORE UPDATE OF path ON episode_files
WHEN NEW.path IS NOT OLD.path AND EXISTS(SELECT 1 FROM rss_candidate_imports WHERE old_episode_file_id=OLD.id)
 AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id WHERE i.old_episode_file_id=OLD.id AND i.retirement_state='pending' AND NOT EXISTS(SELECT 1 FROM episodes WHERE episode_file_id=OLD.id)
 AND (j.phase='committed' OR (j.phase='published' AND EXISTS(SELECT 1 FROM same_path_replacements x WHERE x.operation_id=j.operation_id AND x.state='installed') AND NEW.path=rtrim(json_extract(i.old_file_json,'$.path'),replace(json_extract(i.old_file_json,'$.path'),'/',''))||json_extract(i.old_file_json,'$.quarantine_name')||'/original')))
 AND NOT (NEW.series_id=OLD.series_id
  AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports u JOIN import_journal uj ON uj.operation_id=u.operation_id WHERE u.old_episode_file_id=OLD.id AND uj.phase!='complete')
  AND EXISTS(SELECT 1 FROM series s WHERE s.id=OLD.series_id
   AND substr(NEW.path,1,length(s.path)+1)=s.path||'/'
   AND substr(OLD.path,1,length(s.path)+1)!=s.path||'/'
   AND substr(OLD.path,length(s.path)-length(NEW.path))=substr(NEW.path,length(s.path)+1)))
BEGIN SELECT RAISE(ABORT,'replaced episode path requires retirement checkpoint'); END;
DROP TRIGGER scan_old_episode_path;
CREATE TRIGGER scan_old_episode_path BEFORE UPDATE OF path ON episode_files
WHEN NEW.path IS NOT OLD.path AND EXISTS(SELECT 1 FROM scan_import_replacements r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_episode_file_id=OLD.id AND (j.phase!='complete' OR r.retirement_state='quarantined'))
 AND NOT EXISTS(SELECT 1 FROM scan_import_replacements r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_episode_file_id=OLD.id AND r.retirement_state='pending' AND NOT EXISTS(SELECT 1 FROM episodes WHERE episode_file_id=OLD.id) AND NEW.path=rtrim(json_extract(r.old_file_json,'$.path'),replace(json_extract(r.old_file_json,'$.path'),'/',''))||json_extract(r.old_file_json,'$.quarantine_name')||'/original' AND (j.phase='committed' OR (j.phase='published' AND EXISTS(SELECT 1 FROM same_path_replacements x WHERE x.operation_id=j.operation_id AND x.state='installed'))))
 AND NOT (NEW.series_id=OLD.series_id
  AND NOT EXISTS(SELECT 1 FROM scan_import_replacements u JOIN import_journal uj ON uj.operation_id=u.operation_id WHERE u.old_episode_file_id=OLD.id AND uj.phase!='complete')
  AND EXISTS(SELECT 1 FROM series s WHERE s.id=OLD.series_id
   AND substr(NEW.path,1,length(s.path)+1)=s.path||'/'
   AND substr(OLD.path,1,length(s.path)+1)!=s.path||'/'
   AND substr(OLD.path,length(s.path)-length(NEW.path))=substr(NEW.path,length(s.path)+1)))
BEGIN SELECT RAISE(ABORT,'scan old path requires retirement checkpoint'); END;
