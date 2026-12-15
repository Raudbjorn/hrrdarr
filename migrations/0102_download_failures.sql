-- Opt-in actions are tied to the exact client configuration that was authorized.
CREATE TABLE download_failure_policies (
 provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 provider_revision INTEGER NOT NULL CHECK(provider_revision BETWEEN 1 AND 9007199254740991),
 revision INTEGER NOT NULL CHECK(revision BETWEEN 1 AND 9007199254740991),
 blocklist INTEGER NOT NULL CHECK(blocklist IN (0,1)),
 retry INTEGER NOT NULL CHECK(retry IN (0,1)),
 PRIMARY KEY(provider_id,media_type)
) STRICT;

-- A search result's ordinary fingerprint is namespaced by request UUID. Retain a
-- one-way digest of GUID (or locator) separately to identify it across requests.
CREATE TABLE search_release_identities (
 candidate_id TEXT PRIMARY KEY REFERENCES rss_candidates(id) ON DELETE CASCADE,
 digest TEXT NOT NULL CHECK(length(digest)=64 AND digest NOT GLOB '*[^0-9a-f]*')
) STRICT;

-- The receipt is the immutable source of client, target, indexer and title.
-- A pruned search can never turn an admitted intent into a pending one.
CREATE TABLE download_failures (
 candidate_id TEXT PRIMARY KEY REFERENCES rss_candidates(id) ON DELETE RESTRICT,
 failed_at INTEGER NOT NULL CHECK(failed_at BETWEEN 0 AND 9007199254740991),
 manual INTEGER NOT NULL CHECK(manual IN (0,1)),
 policy_revision INTEGER,
 blocklisted INTEGER NOT NULL CHECK(blocklisted IN (0,1)),
 replacement TEXT NOT NULL CHECK(replacement IN ('disabled','pending','skipped','admitted','released')),
 command_id TEXT UNIQUE REFERENCES search_commands(id) ON DELETE SET NULL,
 recovery_action TEXT CHECK(recovery_action IN ('retry','release')),
 recovery_at INTEGER CHECK(recovery_at BETWEEN 0 AND 9007199254740991),
 recovery_policy_revision INTEGER CHECK(recovery_policy_revision BETWEEN 1 AND 9007199254740991),
 CHECK((recovery_action IS NULL)=(recovery_at IS NULL)),
 CHECK((recovery_action IS 'release')=(replacement='released')),
 CHECK(recovery_action IS NOT 'retry' OR replacement='admitted'),
 CHECK(command_id IS NULL OR replacement='admitted')
) STRICT;
CREATE INDEX download_failures_pending ON download_failures(failed_at,candidate_id) WHERE replacement='pending';
CREATE INDEX failed_release_series ON rss_candidates(series_id) WHERE series_id IS NOT NULL;
CREATE INDEX failed_release_movie ON rss_candidates(movie_id) WHERE movie_id IS NOT NULL;
CREATE TRIGGER failed_receipt_only BEFORE INSERT ON download_failures
WHEN NOT EXISTS (SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND r.status='observed'
 AND NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id)
 AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=r.id))
BEGIN SELECT RAISE(ABORT,'failure requires unprocessed observed receipt'); END;
CREATE TRIGGER failed_receipt_no_import BEFORE INSERT ON download_processing
WHEN EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=NEW.candidate_id)
BEGIN SELECT RAISE(ABORT,'failed receipt cannot import'); END;

-- Only replacement admission or an explicit release frees a failed target.
DROP TRIGGER rss_movie_target_owned;
CREATE TRIGGER rss_movie_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidates owner WHERE owner.id!=NEW.id AND owner.movie_id=NEW.movie_id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id AND f.replacement IN ('admitted','released')) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'movie target already owned'); END;

DROP TRIGGER rss_episode_target_owned;
CREATE TRIGGER rss_episode_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidate_episodes incoming JOIN rss_candidate_episodes existing ON existing.episode_id=incoming.episode_id JOIN rss_candidates owner ON owner.id=existing.candidate_id WHERE incoming.candidate_id=NEW.id AND owner.id!=NEW.id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id AND f.replacement IN ('admitted','released')) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'episode target already owned'); END;
