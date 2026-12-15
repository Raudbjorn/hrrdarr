-- A missing upstream certification remains unknown, including for negated rules.
ALTER TABLE movie_metadata ADD COLUMN certification TEXT CHECK(certification IS NULL OR
 (typeof(certification)='text' AND length(CAST(certification AS BLOB)) BETWEEN 1 AND 256
 AND length(trim(certification))>0 AND instr(certification,char(0))=0
 AND certification NOT GLOB '*['||char(1)||'-'||char(31)||char(127)||'-'||char(159)||']*'));
