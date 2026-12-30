-- A listing can contain jobs without a local submission receipt. Never attach
-- those jobs to a guessed episode or movie, or replay a dispatched mutation.
CREATE TABLE queue_choices (
 id INTEGER PRIMARY KEY,
 provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
 revision INTEGER NOT NULL,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 hash TEXT NOT NULL,
 command_id TEXT NOT NULL,
 candidate_id TEXT REFERENCES rss_candidates(id) ON DELETE CASCADE,
 action TEXT NOT NULL CHECK(action IN ('ignore','remove_delete','remove_keep','mark_imported')),
 status TEXT NOT NULL CHECK(status IN ('pending','running','confirmed','unknown','rejected')),
 blocklist INTEGER NOT NULL CHECK(blocklist IN (0,1)),
 search INTEGER NOT NULL CHECK(search IN (0,1)),
 UNIQUE(provider_id,revision,media_type,hash)
) STRICT;
CREATE INDEX queue_choices_ready ON queue_choices(status,id);
CREATE INDEX queue_choices_receipt ON queue_choices(candidate_id) WHERE candidate_id IS NOT NULL;
