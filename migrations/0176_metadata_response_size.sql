-- Preserve the original constrained error vocabulary and refine only a terminal size refusal.
ALTER TABLE metadata_refresh_commands ADD COLUMN response_too_large INTEGER NOT NULL DEFAULT 0
    CHECK(response_too_large = 0 OR (response_too_large = 1 AND status='failed' AND error_code IS 'invalid_metadata_response'));
