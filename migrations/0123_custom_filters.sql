-- Saved V3 filter criteria are client data, never executable SQL or server predicates.
CREATE TABLE custom_filters (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id BETWEEN 1 AND 2147483647),
    media_type TEXT NOT NULL CHECK (media_type IN ('tv', 'movies')),
    view_type TEXT NOT NULL CHECK (length(CAST(view_type AS BLOB)) BETWEEN 1 AND 64 AND length(trim(view_type)) > 0 AND instr(view_type, char(0)) = 0),
    label TEXT NOT NULL COLLATE NOCASE CHECK (length(CAST(label AS BLOB)) BETWEEN 1 AND 256 AND length(trim(label)) > 0 AND instr(label, char(0)) = 0),
    criteria TEXT NOT NULL CHECK (length(CAST(criteria AS BLOB)) <= 16384 AND json_valid(criteria) AND json_type(criteria) = 'array' AND json_array_length(criteria) BETWEEN 1 AND 64),
    UNIQUE (media_type, view_type, label)
);
CREATE TRIGGER custom_filter_limit BEFORE INSERT ON custom_filters
WHEN (SELECT count(*) FROM custom_filters WHERE media_type = NEW.media_type) >= 256
BEGIN SELECT RAISE(ABORT, 'custom filter limit reached'); END;
