-- Descriptive facts for movie and collection detail (#122): original title, overview, ratings and
-- per-language title translations. A movie metadata refresh owns the movie_metadata columns. A
-- collection graph owns the member columns: members are replaced as a whole at the graph's
-- metadata revision, and the existing member triggers reject any write at another revision, so a
-- reader never sees member facts from two graphs. The collection's own title translations join
-- the collections_metadata_revision trigger like its other graph facts. Image URLs are not stored.
ALTER TABLE movie_metadata ADD COLUMN original_title TEXT CHECK(original_title IS NULL OR (typeof(original_title)='text' AND length(CAST(original_title AS BLOB)) BETWEEN 1 AND 1024 AND instr(original_title,char(0))=0));
ALTER TABLE movie_metadata ADD COLUMN overview TEXT CHECK(overview IS NULL OR (typeof(overview)='text' AND length(CAST(overview AS BLOB)) BETWEEN 1 AND 65536 AND instr(overview,char(0))=0));
-- [{"source":"tmdb","value":7.5,"votes":120,"type":"user"}], at most 16 distinct sources.
ALTER TABLE movie_metadata ADD COLUMN ratings_json TEXT CHECK(ratings_json IS NULL OR (typeof(ratings_json)='text' AND length(CAST(ratings_json AS BLOB))<=8192 AND json_valid(ratings_json) AND json_type(ratings_json)='array' AND json_array_length(ratings_json)<=16));
-- [{"language":"is","title":"..."}], at most 64 distinct languages.
ALTER TABLE movie_metadata ADD COLUMN translations_json TEXT CHECK(translations_json IS NULL OR (typeof(translations_json)='text' AND length(CAST(translations_json AS BLOB))<=65536 AND json_valid(translations_json) AND json_type(translations_json)='array' AND json_array_length(translations_json)<=64));

-- Collection title per language from the graph; a refresh fact, so it joins the revision trigger.
ALTER TABLE movie_collections ADD COLUMN translations_json TEXT CHECK(translations_json IS NULL OR (typeof(translations_json)='text' AND length(CAST(translations_json AS BLOB))<=65536 AND json_valid(translations_json) AND json_type(translations_json)='array' AND json_array_length(translations_json)<=64));
DROP TRIGGER collections_metadata_revision;
CREATE TRIGGER collections_metadata_revision BEFORE UPDATE ON movie_collections BEGIN
 SELECT CASE WHEN NEW.metadata_revision IS NOT OLD.metadata_revision AND (OLD.metadata_revision=9007199254740991 OR NEW.metadata_revision!=OLD.metadata_revision+1) THEN RAISE(ABORT,'collection_revision') END;
 SELECT CASE WHEN (NEW.added IS NOT OLD.added OR NEW.title IS NOT OLD.title OR NEW.sort_title IS NOT OLD.sort_title OR NEW.overview IS NOT OLD.overview OR NEW.images_json IS NOT OLD.images_json OR NEW.last_info_sync IS NOT OLD.last_info_sync OR NEW.graph_complete IS NOT OLD.graph_complete OR NEW.translations_json IS NOT OLD.translations_json) AND (OLD.metadata_revision=9007199254740991 OR NEW.metadata_revision!=OLD.metadata_revision+1) THEN RAISE(ABORT,'collection_revision') END;
END;

ALTER TABLE movie_collection_members ADD COLUMN original_title TEXT CHECK(original_title IS NULL OR (typeof(original_title)='text' AND length(CAST(original_title AS BLOB)) BETWEEN 1 AND 1024 AND instr(original_title,char(0))=0));
ALTER TABLE movie_collection_members ADD COLUMN overview TEXT CHECK(overview IS NULL OR (typeof(overview)='text' AND length(CAST(overview AS BLOB)) BETWEEN 1 AND 65536 AND instr(overview,char(0))=0));
ALTER TABLE movie_collection_members ADD COLUMN certification TEXT CHECK(certification IS NULL OR (typeof(certification)='text' AND length(CAST(certification AS BLOB)) BETWEEN 1 AND 256 AND length(trim(certification))>0 AND instr(certification,char(0))=0 AND certification NOT GLOB '*['||char(1)||'-'||char(31)||char(127)||'-'||char(159)||']*'));
ALTER TABLE movie_collection_members ADD COLUMN ratings_json TEXT CHECK(ratings_json IS NULL OR (typeof(ratings_json)='text' AND length(CAST(ratings_json AS BLOB))<=8192 AND json_valid(ratings_json) AND json_type(ratings_json)='array' AND json_array_length(ratings_json)<=16));
ALTER TABLE movie_collection_members ADD COLUMN translations_json TEXT CHECK(translations_json IS NULL OR (typeof(translations_json)='text' AND length(CAST(translations_json AS BLOB))<=65536 AND json_valid(translations_json) AND json_type(translations_json)='array' AND json_array_length(translations_json)<=64));

-- Element shapes cannot be checked by a column CHECK (no subqueries), so triggers fence them, as
-- for collection images in 0083. The same predicates apply to both tables and both statements.
CREATE TRIGGER movie_metadata_ratings_insert BEFORE INSERT ON movie_metadata WHEN NEW.ratings_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.ratings_json) e WHERE e.type!='object'
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('source','value','votes','type'))
  OR json_type(e.value,'$.source') IS NOT 'text' OR length(json_extract(e.value,'$.source')) NOT BETWEEN 1 AND 32
  OR json_extract(e.value,'$.source') GLOB '*[^a-z0-9_]*'
  OR json_type(e.value,'$.value') NOT IN('integer','real') OR json_extract(e.value,'$.value') NOT BETWEEN 0 AND 100
  OR json_type(e.value,'$.votes') IS NOT 'integer' OR json_extract(e.value,'$.votes') NOT BETWEEN 0 AND 9007199254740991
  OR (json_type(e.value,'$.type') IS NOT NULL AND json_type(e.value,'$.type') NOT IN('null','text'))
  OR length(json_extract(e.value,'$.type'))>32)
  OR (SELECT count(DISTINCT json_extract(value,'$.source')) FROM json_each(NEW.ratings_json))!=json_array_length(NEW.ratings_json)
 THEN RAISE(ABORT,'movie_ratings') END;
END;
CREATE TRIGGER movie_metadata_ratings_update BEFORE UPDATE OF ratings_json ON movie_metadata WHEN NEW.ratings_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.ratings_json) e WHERE e.type!='object'
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('source','value','votes','type'))
  OR json_type(e.value,'$.source') IS NOT 'text' OR length(json_extract(e.value,'$.source')) NOT BETWEEN 1 AND 32
  OR json_extract(e.value,'$.source') GLOB '*[^a-z0-9_]*'
  OR json_type(e.value,'$.value') NOT IN('integer','real') OR json_extract(e.value,'$.value') NOT BETWEEN 0 AND 100
  OR json_type(e.value,'$.votes') IS NOT 'integer' OR json_extract(e.value,'$.votes') NOT BETWEEN 0 AND 9007199254740991
  OR (json_type(e.value,'$.type') IS NOT NULL AND json_type(e.value,'$.type') NOT IN('null','text'))
  OR length(json_extract(e.value,'$.type'))>32)
  OR (SELECT count(DISTINCT json_extract(value,'$.source')) FROM json_each(NEW.ratings_json))!=json_array_length(NEW.ratings_json)
 THEN RAISE(ABORT,'movie_ratings') END;
END;
CREATE TRIGGER movie_metadata_translations_insert BEFORE INSERT ON movie_metadata WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
CREATE TRIGGER movie_metadata_translations_update BEFORE UPDATE OF translations_json ON movie_metadata WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
CREATE TRIGGER collection_member_ratings_insert BEFORE INSERT ON movie_collection_members WHEN NEW.ratings_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.ratings_json) e WHERE e.type!='object'
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('source','value','votes','type'))
  OR json_type(e.value,'$.source') IS NOT 'text' OR length(json_extract(e.value,'$.source')) NOT BETWEEN 1 AND 32
  OR json_extract(e.value,'$.source') GLOB '*[^a-z0-9_]*'
  OR json_type(e.value,'$.value') NOT IN('integer','real') OR json_extract(e.value,'$.value') NOT BETWEEN 0 AND 100
  OR json_type(e.value,'$.votes') IS NOT 'integer' OR json_extract(e.value,'$.votes') NOT BETWEEN 0 AND 9007199254740991
  OR (json_type(e.value,'$.type') IS NOT NULL AND json_type(e.value,'$.type') NOT IN('null','text'))
  OR length(json_extract(e.value,'$.type'))>32)
  OR (SELECT count(DISTINCT json_extract(value,'$.source')) FROM json_each(NEW.ratings_json))!=json_array_length(NEW.ratings_json)
 THEN RAISE(ABORT,'movie_ratings') END;
END;
CREATE TRIGGER collection_member_ratings_update BEFORE UPDATE OF ratings_json ON movie_collection_members WHEN NEW.ratings_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.ratings_json) e WHERE e.type!='object'
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('source','value','votes','type'))
  OR json_type(e.value,'$.source') IS NOT 'text' OR length(json_extract(e.value,'$.source')) NOT BETWEEN 1 AND 32
  OR json_extract(e.value,'$.source') GLOB '*[^a-z0-9_]*'
  OR json_type(e.value,'$.value') NOT IN('integer','real') OR json_extract(e.value,'$.value') NOT BETWEEN 0 AND 100
  OR json_type(e.value,'$.votes') IS NOT 'integer' OR json_extract(e.value,'$.votes') NOT BETWEEN 0 AND 9007199254740991
  OR (json_type(e.value,'$.type') IS NOT NULL AND json_type(e.value,'$.type') NOT IN('null','text'))
  OR length(json_extract(e.value,'$.type'))>32)
  OR (SELECT count(DISTINCT json_extract(value,'$.source')) FROM json_each(NEW.ratings_json))!=json_array_length(NEW.ratings_json)
 THEN RAISE(ABORT,'movie_ratings') END;
END;
CREATE TRIGGER collection_member_translations_insert BEFORE INSERT ON movie_collection_members WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
CREATE TRIGGER collection_member_translations_update BEFORE UPDATE OF translations_json ON movie_collection_members WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
CREATE TRIGGER collection_translations_insert BEFORE INSERT ON movie_collections WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
CREATE TRIGGER collection_translations_update BEFORE UPDATE OF translations_json ON movie_collections WHEN NEW.translations_json IS NOT NULL BEGIN
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.translations_json) e WHERE e.type!='object'
  OR (SELECT count(*) FROM json_each(e.value))!=2
  OR EXISTS(SELECT 1 FROM json_each(e.value) f WHERE f.key NOT IN('language','title'))
  OR json_type(e.value,'$.language') IS NOT 'text' OR length(json_extract(e.value,'$.language')) NOT BETWEEN 2 AND 6
  OR json_extract(e.value,'$.language') GLOB '*[^a-z-]*'
  OR json_type(e.value,'$.title') IS NOT 'text' OR length(CAST(json_extract(e.value,'$.title') AS BLOB)) NOT BETWEEN 1 AND 1024
  OR instr(json_extract(e.value,'$.title'),char(0))!=0)
  OR (SELECT count(DISTINCT json_extract(value,'$.language')) FROM json_each(NEW.translations_json))!=json_array_length(NEW.translations_json)
 THEN RAISE(ABORT,'movie_translations') END;
END;
