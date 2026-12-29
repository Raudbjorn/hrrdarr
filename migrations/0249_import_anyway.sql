-- The user can accept a finished download that the profile rules refuse.
ALTER TABLE download_processing ADD COLUMN import_anyway INTEGER NOT NULL DEFAULT 0 CHECK(import_anyway IN (0,1));
-- A download whose file was imported outside its own processing, by hand or by a folder scan.
ALTER TABLE download_failures ADD COLUMN imported_operation TEXT REFERENCES import_journal(operation_id) ON DELETE RESTRICT;
