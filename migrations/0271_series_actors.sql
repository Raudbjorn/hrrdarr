-- Ordered [name, character] pairs. NULL preserves the distinction from an explicitly empty cast.
ALTER TABLE series ADD COLUMN actors_json TEXT CHECK(actors_json IS NULL OR
 (typeof(actors_json)='text' AND length(CAST(actors_json AS BLOB))<=2097152
 AND json_valid(actors_json) AND json_type(actors_json)='array' AND json_array_length(actors_json)<=500));
