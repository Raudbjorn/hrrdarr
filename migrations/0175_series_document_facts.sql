-- Unknown until the next catalog refresh. Never infer a premiere from the year.
ALTER TABLE series ADD COLUMN overview TEXT CHECK(overview IS NULL OR
    (typeof(overview)='text' AND length(CAST(overview AS BLOB)) BETWEEN 1 AND 65536 AND instr(overview,char(0))=0));
ALTER TABLE series ADD COLUMN first_aired TEXT CHECK(first_aired IS NULL OR
    (length(first_aired)=10 AND date(first_aired,'+0 days') IS first_aired AND substr(first_aired,1,4)<>'0000'));
ALTER TABLE series ADD COLUMN certification TEXT CHECK(certification IS NULL OR
    (typeof(certification)='text' AND length(CAST(certification AS BLOB)) BETWEEN 1 AND 1024 AND instr(certification,char(0))=0));
ALTER TABLE series ADD COLUMN rating REAL CHECK(rating IS NULL OR (typeof(rating)='real' AND rating BETWEEN 0 AND 10));
ALTER TABLE series ADD COLUMN tmdb_id INTEGER CHECK(tmdb_id IS NULL OR (typeof(tmdb_id)='integer' AND tmdb_id BETWEEN 1 AND 9007199254740991));
