-- A download belongs to its client, remote ID and media type. The client revision on a receipt
-- records what submitted it. It no longer has to be the current one, because every edit of the
-- client, even a new name, starts a revision. The guards and queries that use this view now
-- compare with the current revision, and removed clients keep the one that submitted.
-- A Usenet server numbers its own jobs, so after a move to another server the same ID can be a
-- job that was not started here. Downloads from before the move keep the revision that submitted
-- them, which those guards refuse.
CREATE TABLE moved_clients(
 provider_id TEXT PRIMARY KEY NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
 -- The first client revision on the current server.
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision BETWEEN 2 AND 9007199254740991)
);
DROP VIEW tracked_downloads;
CREATE VIEW tracked_downloads AS
 SELECT r.*, coalesce((SELECT p.revision FROM providers p WHERE p.id=r.client_id AND NOT EXISTS(
                         SELECT 1 FROM moved_clients m WHERE m.provider_id=p.id AND r.client_revision<m.revision)),
                      r.client_revision) AS tracking_revision
 FROM rss_candidates r;
DROP TRIGGER rss_observed_remote_owner;
CREATE TRIGGER rss_observed_remote_owner BEFORE UPDATE OF observed_hash ON rss_candidates
WHEN NEW.observed_hash IS NOT NULL AND EXISTS(SELECT 1 FROM rss_candidates r JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id
 WHERE r.client_id=NEW.client_id AND r.observed_hash=NEW.observed_hash AND r.id!=NEW.id
  AND NOT EXISTS(SELECT 1 FROM moved_clients m WHERE m.provider_id=r.client_id AND r.client_revision<m.revision))
BEGIN SELECT RAISE(ABORT,'remote download belongs to another receipt'); END;
DROP TABLE client_tag_revisions;
