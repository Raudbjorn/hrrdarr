-- Remote artwork sources and their validated local cache (#122).
-- A source is the provider image currently describing one owner's cover type. Owners are
-- provider identities (TMDb movie, collection and person; TVDB series), never library row ids,
-- so catalog-only movies have artwork and equal movie and series numbers stay distinct.
-- The application admits each URL against its host allowlist before insert and again before
-- any fetch; these CHECKs only bound the stored shape.
CREATE TABLE artwork_sources (
 id INTEGER PRIMARY KEY,
 domain TEXT NOT NULL CHECK(domain IN('movie','series','collection','person')),
 owner_id INTEGER NOT NULL CHECK(owner_id BETWEEN 1 AND 9007199254740991),
 cover_type TEXT NOT NULL CHECK(cover_type IN('poster','fanart','banner','logo','clearlogo','landscape','headshot')),
 remote_url TEXT NOT NULL CHECK(length(CAST(remote_url AS BLOB)) BETWEEN 9 AND 2048 AND substr(remote_url,1,8)='https://' AND instr(remote_url,char(0))=0),
 revision INTEGER NOT NULL DEFAULT 1 CHECK(revision BETWEEN 1 AND 9007199254740991),
 observed_at INTEGER NOT NULL CHECK(observed_at>=0),
 UNIQUE(domain,owner_id,cover_type),
 -- People have only headshots; titles and collections never do.
 CHECK((domain='person')=(cover_type='headshot'))
) STRICT;
CREATE INDEX artwork_sources_observed ON artwork_sources(observed_at,id);
-- Bytes live in the application's private artwork directory under `file_name` alone; a request
-- never supplies a path. `stale` asks for conditional revalidation before the next serve, and a
-- `retired` row is never served: it only waits for its file to be removed.
CREATE TABLE artwork_cache (
 id INTEGER PRIMARY KEY,
 domain TEXT NOT NULL CHECK(domain IN('movie','series','collection','person')),
 owner_id INTEGER NOT NULL CHECK(owner_id BETWEEN 1 AND 9007199254740991),
 cover_type TEXT NOT NULL CHECK(cover_type IN('poster','fanart','banner','logo','clearlogo','landscape','headshot')),
 source_url TEXT NOT NULL CHECK(length(CAST(source_url AS BLOB)) BETWEEN 9 AND 2048 AND instr(source_url,char(0))=0),
 file_name TEXT NOT NULL UNIQUE CHECK(length(file_name)=32 AND file_name NOT GLOB '*[^0-9a-f]*'),
 content_sha256 TEXT NOT NULL CHECK(length(content_sha256)=64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'),
 byte_length INTEGER NOT NULL CHECK(byte_length BETWEEN 1 AND 8388608),
 mime TEXT NOT NULL CHECK(mime IN('image/jpeg','image/png','image/gif','image/webp')),
 fetched_at INTEGER NOT NULL CHECK(fetched_at>=0),
 validated_at INTEGER NOT NULL CHECK(validated_at>=0),
 etag TEXT CHECK(etag IS NULL OR (length(CAST(etag AS BLOB)) BETWEEN 1 AND 256 AND instr(etag,char(0))=0)),
 last_modified TEXT CHECK(last_modified IS NULL OR (length(CAST(last_modified AS BLOB)) BETWEEN 1 AND 64 AND instr(last_modified,char(0))=0)),
 stale INTEGER NOT NULL DEFAULT 0 CHECK(stale IN(0,1)),
 retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN(0,1))
) STRICT;
CREATE UNIQUE INDEX artwork_cache_live ON artwork_cache(domain,owner_id,cover_type) WHERE retired=0;
CREATE INDEX artwork_cache_retired ON artwork_cache(id) WHERE retired=1;
-- Orphan cleanup asks whether any credit still names a person.
CREATE INDEX movie_credits_person ON movie_credits(person_tmdb_id);
-- Existing credits already carry provider headshot references (0047, "Remote provider references
-- only"). Register the first headshot per person so the UI can switch to the artwork route without
-- waiting for a refresh; rows the CHECKs refuse are skipped, and fetches re-admit every URL.
INSERT OR IGNORE INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at)
SELECT 'person',c.person_tmdb_id,'headshot',json_extract(i.value,'$.url'),unixepoch()
FROM movie_credits c, json_each(c.images_json) i
WHERE json_valid(c.images_json) AND json_extract(i.value,'$.cover_type')='headshot'
 AND json_type(i.value,'$.url')='text'
ORDER BY c.id,i.key;
