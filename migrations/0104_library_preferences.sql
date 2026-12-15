CREATE TABLE library_preferences (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
    settings TEXT NOT NULL CHECK(typeof(settings)='text' AND length(CAST(settings AS BLOB))<=65536 AND json_valid(settings) AND json_type(settings)='object')
);
