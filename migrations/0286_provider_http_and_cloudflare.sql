-- Per-provider HTTP timeout configuration and Cloudflare challenge classification
-- in provider test observations and indexer backoff health reporting.

CREATE TABLE provider_http_options (
    provider_id TEXT PRIMARY KEY NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
    timeout_seconds INTEGER NOT NULL CHECK (typeof(timeout_seconds)='integer' AND timeout_seconds BETWEEN 1 AND 300)
) STRICT;

ALTER TABLE indexer_status ADD COLUMN last_error_code TEXT DEFAULT NULL
    CHECK (last_error_code IS NULL OR last_error_code IN ('cloudflare_challenge'));

-- Rebuild provider_tests to add 'cloudflare_challenge' to the closed error_code CHECK set.
PRAGMA legacy_alter_table=ON;
CREATE TABLE provider_tests_next (
    provider_id TEXT PRIMARY KEY NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
    config_revision INTEGER NOT NULL CHECK (typeof(config_revision)='integer' AND config_revision BETWEEN 1 AND 9007199254740991),
    tested_at INTEGER NOT NULL CHECK (typeof(tested_at)='integer' AND tested_at>=0),
    status TEXT NOT NULL CHECK (status IN ('success','failure')),
    error_code TEXT,
    CHECK ((status='success' AND error_code IS NULL) OR (status='failure' AND error_code IS NOT NULL AND error_code IN
      ('invalid_request','unsupported','authentication','rate_limited','invalid_response','transport_error','timeout','response_too_large','redirect_rejected','cloudflare_challenge')))
);
INSERT INTO provider_tests_next(provider_id,config_revision,tested_at,status,error_code)
    SELECT provider_id,config_revision,tested_at,status,error_code FROM provider_tests;
ALTER TABLE provider_tests RENAME TO provider_tests_previous;
ALTER TABLE provider_tests_next RENAME TO provider_tests;
DROP TABLE provider_tests_previous;
PRAGMA legacy_alter_table=OFF;

CREATE TRIGGER provider_test_insert_owner BEFORE INSERT ON provider_tests
WHEN NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.config_revision AND implementation IN (SELECT implementation FROM provider_implementations))
BEGIN SELECT RAISE(ABORT,'provider test revision or implementation mismatch'); END;
CREATE TRIGGER provider_test_update_owner BEFORE UPDATE ON provider_tests
WHEN NEW.provider_id IS NOT OLD.provider_id OR NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.config_revision AND implementation IN (SELECT implementation FROM provider_implementations))
BEGIN SELECT RAISE(ABORT,'provider test revision or implementation mismatch'); END;
