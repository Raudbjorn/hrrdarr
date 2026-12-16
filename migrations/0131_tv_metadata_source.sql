-- TV text preference is independent of a show's original language.
CREATE TABLE tv_metadata_source (
 id INTEGER PRIMARY KEY CHECK(id=1),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
 language TEXT NOT NULL CHECK(length(language)=2 AND language NOT GLOB '*[^a-z]*')
);
INSERT INTO tv_metadata_source(id,revision,language) VALUES(1,1,'en');
CREATE TABLE tv_series_languages (
 series_id INTEGER PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
 language TEXT NOT NULL CHECK(length(language)=2 AND language NOT GLOB '*[^a-z]*')
);
