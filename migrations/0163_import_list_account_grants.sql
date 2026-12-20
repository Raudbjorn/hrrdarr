-- Account grants beyond Trakt: plex.tv PIN sign-in (Plex watchlist), Simkl PIN authorization and
-- the MyAnimeList authorization code grant with PKCE reuse the connection and session tables of
-- 0096. Plex and Simkl tokens do not expire; their connections store the largest integer as their
-- expiry and refresh time, so the `connected` shape is unchanged. A MyAnimeList session keeps its
-- sealed PKCE verifier and state in `device_code` and the placeholder user code `browser`.
-- Only implementations with a grant flow may hold a connection or a session.
DROP TRIGGER import_list_oauth_connections_implementation;
CREATE TRIGGER import_list_oauth_connections_implementation BEFORE INSERT ON import_list_oauth_connections
WHEN coalesce((SELECT implementation FROM import_lists WHERE id=NEW.list_id),'') NOT IN ('trakt','plex','simkl','mal')
BEGIN SELECT RAISE(ABORT,'import list implementation has no authorization flow'); END;
DROP TRIGGER import_list_oauth_sessions_implementation;
CREATE TRIGGER import_list_oauth_sessions_implementation BEFORE INSERT ON import_list_oauth_sessions
WHEN coalesce((SELECT implementation FROM import_lists WHERE id=NEW.list_id),'') NOT IN ('trakt','plex','simkl','mal')
BEGIN SELECT RAISE(ABORT,'import list implementation has no authorization flow'); END;
