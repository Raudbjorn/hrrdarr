-- OAuth device authorization for import lists (Trakt). A list without a connection keeps the
-- static-token behaviour; a connection, once present, is the only credential its syncs use.
--
-- Connection: the current access/refresh pair, AEAD-sealed in `credentials` with the import-list
-- key under a context distinct from the list's own secrets. Refresh tokens are single-use, so a
-- refresh is claimed first (`state='refreshing'`, `refresh_claimed_at`) under a revision check;
-- exactly one claimant sends it, and the replacement pair and its expiry are written by one
-- revision-checked UPDATE. A claim whose outcome was lost (crash, cancellation, ambiguous answer)
-- becomes `reconnect_required` and is never replayed; the sealed pair is cleared at that point.
-- `revision` advances by exactly one on every change. `connection_id` names one approved grant: it
-- is replaced on every approval, so a refresh claimed against an earlier grant can never match a
-- later one, even after a disconnect deleted the row and a new approval restarted `revision` at 1.
CREATE TABLE import_list_oauth_connections (
 list_id TEXT PRIMARY KEY NOT NULL REFERENCES import_lists(id) ON DELETE CASCADE,
 connection_id TEXT NOT NULL CHECK(typeof(connection_id)='text' AND length(connection_id)=36),
 state TEXT NOT NULL CHECK(state IN ('connected','refreshing','reconnect_required')),
 reason TEXT CHECK(reason IS NULL OR (length(reason) BETWEEN 1 AND 64 AND reason NOT GLOB '*[^a-z0-9_]*')),
 credentials BLOB CHECK(credentials IS NULL OR (typeof(credentials)='blob' AND length(credentials) BETWEEN 29 AND 16384)),
 expires_at INTEGER CHECK(expires_at IS NULL OR (typeof(expires_at)='integer' AND expires_at BETWEEN 0 AND 9007199254740991)),
 refresh_after INTEGER CHECK(refresh_after IS NULL OR (typeof(refresh_after)='integer' AND refresh_after BETWEEN 0 AND 9007199254740991)),
 refresh_claimed_at INTEGER CHECK(refresh_claimed_at IS NULL OR (typeof(refresh_claimed_at)='integer' AND refresh_claimed_at BETWEEN 0 AND 9007199254740991)),
 revision INTEGER NOT NULL DEFAULT 1 CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
 connected_at INTEGER NOT NULL CHECK(typeof(connected_at)='integer' AND connected_at BETWEEN 0 AND 9007199254740991),
 refreshed_at INTEGER CHECK(refreshed_at IS NULL OR (typeof(refreshed_at)='integer' AND refreshed_at BETWEEN 0 AND 9007199254740991)),
 updated_at INTEGER NOT NULL CHECK(typeof(updated_at)='integer' AND updated_at BETWEEN 0 AND 9007199254740991),
 CHECK(
  (state='connected' AND credentials IS NOT NULL AND expires_at IS NOT NULL AND refresh_after IS NOT NULL AND refresh_claimed_at IS NULL AND reason IS NULL)
  OR (state='refreshing' AND credentials IS NOT NULL AND expires_at IS NOT NULL AND refresh_after IS NOT NULL AND refresh_claimed_at IS NOT NULL AND reason IS NULL)
  OR (state='reconnect_required' AND credentials IS NULL AND refresh_claimed_at IS NULL AND reason IS NOT NULL)
 )
);
CREATE TRIGGER import_list_oauth_connections_revision BEFORE UPDATE ON import_list_oauth_connections
WHEN NEW.revision!=OLD.revision+1
BEGIN SELECT RAISE(ABORT,'import list connection revisions advance by one'); END;
CREATE TRIGGER import_list_oauth_connections_identity BEFORE UPDATE ON import_list_oauth_connections
WHEN NEW.list_id IS NOT OLD.list_id
BEGIN SELECT RAISE(ABORT,'import list connection identity is immutable'); END;
-- Only implementations with a device authorization flow may hold a connection or a session.
CREATE TRIGGER import_list_oauth_connections_implementation BEFORE INSERT ON import_list_oauth_connections
WHEN (SELECT implementation FROM import_lists WHERE id=NEW.list_id) IS NOT 'trakt'
BEGIN SELECT RAISE(ABORT,'import list implementation has no authorization flow'); END;

-- Device authorization in progress (or its last outcome) for one list. The device code is a bearer
-- secret for the poll endpoint: sealed while pending and cleared once the session ends. The user
-- code and verification URL are what the user is shown. `next_poll_at` is the server-side pacing
-- fence: a poll is claimed by advancing it with a compare-and-set, so concurrent callers never poll
-- twice inside one interval, and nothing polls after `expires_at`. `poll_claimed_at` holds that claim
-- until the poll's outcome is recorded: no second poll (and no local expiry) can overtake an
-- exchange that may have consumed an approved code. A claim older than its stale bound was lost.
CREATE TABLE import_list_oauth_sessions (
 list_id TEXT PRIMARY KEY NOT NULL REFERENCES import_lists(id) ON DELETE CASCADE,
 session_id TEXT NOT NULL CHECK(typeof(session_id)='text' AND length(session_id)=36),
 status TEXT NOT NULL CHECK(status IN ('pending','approved','denied','expired','failed')),
 device_code BLOB CHECK(device_code IS NULL OR (typeof(device_code)='blob' AND length(device_code) BETWEEN 29 AND 4096)),
 user_code TEXT NOT NULL CHECK(typeof(user_code)='text' AND length(user_code) BETWEEN 1 AND 32 AND user_code NOT GLOB '*[^A-Za-z0-9-]*'),
 verification_url TEXT NOT NULL CHECK(typeof(verification_url)='text' AND length(verification_url) BETWEEN 8 AND 512 AND (substr(verification_url,1,8)='https://' OR substr(verification_url,1,7)='http://')),
 interval_seconds INTEGER NOT NULL CHECK(typeof(interval_seconds)='integer' AND interval_seconds BETWEEN 1 AND 3600),
 expires_at INTEGER NOT NULL CHECK(typeof(expires_at)='integer' AND expires_at BETWEEN 0 AND 9007199254740991),
 next_poll_at INTEGER NOT NULL CHECK(typeof(next_poll_at)='integer' AND next_poll_at BETWEEN 0 AND 9007199254740991),
 poll_claimed_at INTEGER CHECK(poll_claimed_at IS NULL OR (typeof(poll_claimed_at)='integer' AND poll_claimed_at BETWEEN 0 AND 9007199254740991)),
 polls INTEGER NOT NULL DEFAULT 0 CHECK(typeof(polls)='integer' AND polls BETWEEN 0 AND 100000),
 error_code TEXT CHECK(error_code IS NULL OR (length(error_code) BETWEEN 1 AND 64 AND error_code NOT GLOB '*[^a-z0-9_]*')),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(typeof(updated_at)='integer' AND updated_at BETWEEN 0 AND 9007199254740991),
 CHECK((status='pending')=(device_code IS NOT NULL)),
 CHECK(status='pending' OR poll_claimed_at IS NULL)
);
CREATE TRIGGER import_list_oauth_sessions_implementation BEFORE INSERT ON import_list_oauth_sessions
WHEN (SELECT implementation FROM import_lists WHERE id=NEW.list_id) IS NOT 'trakt'
BEGIN SELECT RAISE(ABORT,'import list implementation has no authorization flow'); END;
CREATE TRIGGER import_list_oauth_sessions_identity BEFORE UPDATE ON import_list_oauth_sessions
WHEN NEW.list_id IS NOT OLD.list_id OR NEW.session_id IS NOT OLD.session_id OR NEW.created_at IS NOT OLD.created_at
BEGIN SELECT RAISE(ABORT,'import list authorization session identity is immutable'); END;
