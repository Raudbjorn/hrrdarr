-- Store optional descriptive facts on discovery candidates so discovery filters and rich views
-- work immediately after feed refresh without creating library rows or polluting movie_metadata.
ALTER TABLE movie_discovery_candidates ADD COLUMN overview TEXT
    CHECK(overview IS NULL OR (typeof(overview)='text' AND length(CAST(overview AS BLOB)) BETWEEN 1 AND 65536 AND instr(overview,char(0))=0));
ALTER TABLE movie_discovery_candidates ADD COLUMN runtime INTEGER
    CHECK(runtime IS NULL OR (typeof(runtime)='integer' AND runtime BETWEEN 0 AND 10080));
ALTER TABLE movie_discovery_candidates ADD COLUMN in_cinemas TEXT
    CHECK(in_cinemas IS NULL OR length(in_cinemas) BETWEEN 19 AND 29);
ALTER TABLE movie_discovery_candidates ADD COLUMN status TEXT
    CHECK(status IS NULL OR status IN ('tba','announced','in_cinemas','released','deleted'));
ALTER TABLE movie_discovery_candidates ADD COLUMN certification TEXT
    CHECK(certification IS NULL OR (typeof(certification)='text' AND length(CAST(certification AS BLOB)) BETWEEN 1 AND 256
    AND length(trim(certification))>0 AND instr(certification,char(0))=0
    AND certification NOT GLOB '*['||char(1)||'-'||char(31)||char(127)||'-'||char(159)||']*'));
ALTER TABLE movie_discovery_candidates ADD COLUMN certification_country TEXT
    CHECK(certification_country IS NULL OR certification_country IN ('au','br','ca','fr','de','gb','in','ie','it','nz','ro','es','us'));
ALTER TABLE movie_discovery_candidates ADD COLUMN studio TEXT
    CHECK(studio IS NULL OR (typeof(studio)='text' AND length(CAST(studio AS BLOB)) BETWEEN 1 AND 1024
    AND length(trim(studio,char(9,10,11,12,13,32,133,160,5760,8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)))>0
    AND instr(studio,char(0))=0 AND studio NOT GLOB '*['||char(1)||'-'||char(31)||char(127)||'-'||char(159)||']*'));
ALTER TABLE movie_discovery_candidates ADD COLUMN genres_json TEXT
    CHECK(genres_json IS NULL OR (typeof(genres_json)='text' AND length(CAST(genres_json AS BLOB))<=65536
    AND CASE WHEN json_valid(genres_json) THEN json_type(genres_json)='array' AND json_array_length(genres_json)<=128 ELSE 0 END));
ALTER TABLE movie_discovery_candidates ADD COLUMN ratings_json TEXT
    CHECK(ratings_json IS NULL OR (typeof(ratings_json)='text' AND length(CAST(ratings_json AS BLOB))<=8192
    AND json_valid(ratings_json) AND json_type(ratings_json)='array' AND json_array_length(ratings_json)<=16));
