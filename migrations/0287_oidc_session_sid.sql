-- Persist the domain-separated SHA-256 digest of an OIDC session ID (`sid`) alongside kept
-- external sessions so targeted OIDC back-channel logout continues matching after a restart.
-- Pre-upgrade external sessions lack a recorded SID, so end them on upgrade while preserving
-- local-password sessions (`external_identity IS NULL`).
ALTER TABLE administrator_sessions ADD COLUMN oidc_sid_digest TEXT CHECK(length(oidc_sid_digest)=64);
DELETE FROM administrator_sessions WHERE external_identity IS NOT NULL;
