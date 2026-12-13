-- Bound download-client scopes per media domain to match selection and tag-reference limits (128).
-- Counts all download-client implementations (enabled or disabled, across all protocols) per media
-- domain independently. Triggers fire only on subsequent writes so existing over-limit databases
-- upgrade non-destructively and remain readable/deletable until reconciled to <= 128 per domain.
-- A later migration that rebuilds provider_scopes must recreate both triggers after copying rows;
-- re-inserting rows through these triggers would reject an over-limit database's existing scopes.
CREATE TRIGGER download_client_scope_capacity_insert
BEFORE INSERT ON provider_scopes
WHEN EXISTS (
    SELECT 1
    FROM provider_implementations
    WHERE implementation = NEW.implementation
      AND kind = 'download_client'
)
AND (
    SELECT count(*)
    FROM provider_scopes s
    JOIN provider_implementations r ON r.implementation = s.implementation
    WHERE r.kind = 'download_client'
      AND s.media_type = NEW.media_type
      AND s.provider_id <> NEW.provider_id
) >= 128
BEGIN
    SELECT RAISE(ABORT, 'download_client_capacity');
END;

CREATE TRIGGER download_client_scope_capacity_update
BEFORE UPDATE OF implementation, media_type, provider_id ON provider_scopes
WHEN EXISTS (
    SELECT 1
    FROM provider_implementations
    WHERE implementation = NEW.implementation
      AND kind = 'download_client'
)
AND (
    NEW.media_type IS NOT OLD.media_type
    OR NEW.implementation IS NOT OLD.implementation
    OR NEW.provider_id IS NOT OLD.provider_id
)
AND (
    SELECT count(*)
    FROM provider_scopes s
    JOIN provider_implementations r ON r.implementation = s.implementation
    WHERE r.kind = 'download_client'
      AND s.media_type = NEW.media_type
      AND NOT (s.provider_id = OLD.provider_id AND s.media_type = OLD.media_type)
) >= 128
BEGIN
    SELECT RAISE(ABORT, 'download_client_capacity');
END;
