-- Administration rotates one independently versioned key per API surface.
-- A revocation advances the version while erasing the digest. No API key is
-- provisioned by migration or setup.
CREATE TABLE application_credentials (
 application TEXT PRIMARY KEY CHECK(application IN ('native','sonarr','radarr')),
 revision INTEGER NOT NULL DEFAULT 0 CHECK(typeof(revision)='integer' AND revision BETWEEN 0 AND 9007199254740991),
 key_digest TEXT CHECK(key_digest IS NULL OR (
   revision>0 AND typeof(key_digest)='text' AND length(key_digest)=64
   AND length(CAST(key_digest AS BLOB))=64 AND key_digest NOT GLOB '*[^0-9a-f]*'))
) WITHOUT ROWID;
INSERT INTO application_credentials(application) VALUES('native'),('sonarr'),('radarr');
