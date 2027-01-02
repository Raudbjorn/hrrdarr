ALTER TABLE completed_download_handling_settings ADD COLUMN retry_failed INTEGER NOT NULL DEFAULT 1 CHECK(retry_failed IN (0,1));
ALTER TABLE completed_download_handling_settings ADD COLUMN retry_interactive INTEGER NOT NULL DEFAULT 1 CHECK(retry_interactive IN (0,1));
ALTER TABLE completed_download_handling_settings ADD COLUMN poll_minutes INTEGER NOT NULL DEFAULT 1 CHECK(poll_minutes BETWEEN 1 AND 1440);
