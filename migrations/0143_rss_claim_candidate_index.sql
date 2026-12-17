-- The V3 history receipt origins check claim ownership per observed candidate.
-- The claims primary key leads with client_id, so a candidate-first lookup scans
-- every claim for that client. This index makes the ownership seek direct.
CREATE INDEX rss_hash_claims_candidate ON rss_hash_claims(candidate_id, client_id);