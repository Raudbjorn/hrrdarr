-- Persist the domain-separated SHA-256 digest of an OIDC session ID (`sid`) alongside kept
-- external sessions so targeted OIDC back-channel logout continues matching after a restart.
ALTER TABLE administrator_sessions ADD COLUMN oidc_sid_digest TEXT CHECK(length(oidc_sid_digest)=64);
