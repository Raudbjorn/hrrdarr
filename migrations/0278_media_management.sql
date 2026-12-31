ALTER TABLE import_policies ADD COLUMN media_management_json TEXT
 CHECK(media_management_json IS NULL OR (typeof(media_management_json)='text' AND length(CAST(media_management_json AS BLOB)) <= 32768 AND json_valid(media_management_json)));
