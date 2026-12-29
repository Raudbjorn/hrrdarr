-- Sessions the administrator chose to keep across restarts. Neither the session token nor its
-- proof is stored, only their digests. Other sessions stay in memory.
CREATE TABLE administrator_sessions (
 token_digest TEXT PRIMARY KEY CHECK(length(token_digest)=64),
 proof_digest TEXT NOT NULL CHECK(length(proof_digest)=64),
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 used_at INTEGER NOT NULL CHECK(used_at BETWEEN 0 AND 9007199254740991),
 -- The configured external identity that signed in, or NULL for the local password. Removing or
 -- changing that identity ends the session.
 external_identity TEXT CHECK(length(external_identity)=64)
) STRICT;
