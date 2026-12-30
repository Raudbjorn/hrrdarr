ALTER TABLE provider_scopes ADD COLUMN multi_languages TEXT NOT NULL DEFAULT '[]'
 CHECK(json_valid(multi_languages) AND json_type(multi_languages)='array' AND json_array_length(multi_languages)<=58 AND (implementation IN ('newznab','torznab') OR multi_languages='[]'));
ALTER TABLE provider_scopes ADD COLUMN fail_downloads TEXT NOT NULL DEFAULT '[]'
 CHECK(json_valid(fail_downloads) AND json_type(fail_downloads)='array' AND json_array_length(fail_downloads)<=3 AND (implementation IN ('newznab','torznab') OR fail_downloads='[]'));
ALTER TABLE provider_scopes ADD COLUMN reject_blocklisted_hashes INTEGER NOT NULL DEFAULT 0
 CHECK(reject_blocklisted_hashes=0 OR (implementation='torznab' AND reject_blocklisted_hashes=1));
ALTER TABLE provider_scopes ADD COLUMN reject_blocked_extensions INTEGER NOT NULL DEFAULT 0
 CHECK(reject_blocked_extensions=0 OR (implementation='torznab' AND media_type='tv' AND reject_blocked_extensions=1));

CREATE TABLE tv_rejected_extensions (
 id INTEGER PRIMARY KEY CHECK(id=1),
 extensions TEXT NOT NULL CHECK(length(extensions)<=1024)
) STRICT;
INSERT INTO tv_rejected_extensions VALUES(1,'');
