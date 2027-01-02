-- Persist the domain-separated SHA-256 digest of an OIDC session ID (`sid`) alongside kept
-- external sessions so targeted OIDC back-channel logout continues matching after a restart,
-- and persist OIDC back-channel logout `jti` replay digests through their acceptance window.
-- Pre-upgrade external sessions lack a recorded SID, so end them on upgrade while preserving
-- local-password sessions (`external_identity IS NULL`).
ALTER TABLE administrator_sessions ADD COLUMN oidc_sid_digest TEXT CHECK(length(oidc_sid_digest)=64);
DELETE FROM administrator_sessions WHERE external_identity IS NOT NULL;
CREATE TABLE oidc_logout_jti (
 jti_digest TEXT PRIMARY KEY NOT NULL CHECK(length(jti_digest)=64 AND jti_digest NOT GLOB '*[^0-9a-f]*'),
 expires_at INTEGER NOT NULL CHECK(expires_at BETWEEN 0 AND 9007199254740991)
) STRICT;
CREATE INDEX idx_oidc_logout_jti_expires_at ON oidc_logout_jti(expires_at);
