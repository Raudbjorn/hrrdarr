-- Admit the two optional, validated Freebox recovery facts in the receipt identity.
DROP TRIGGER rss_identity_closed;
CREATE TRIGGER rss_identity_closed BEFORE UPDATE OF status,submission_identity_json ON rss_candidates
WHEN NEW.status='prepared' AND (
 (SELECT count(*) FROM json_each(NEW.submission_identity_json)) NOT BETWEEN 5 AND 7
 OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json) WHERE key NOT IN ('version','target','hashes','settings_fingerprint','payload_sha256','freebox_first','freebox_stop_ratio'))
 OR json_type(NEW.submission_identity_json,'$.version') IS NOT 'integer'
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
)
BEGIN SELECT RAISE(ABORT,'submission identity must contain only validated receipt facts'); END;
