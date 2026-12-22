-- X (Twitter) account authorization for notifications: the OAuth 2.0 authorization code grant
-- with PKCE and single-use refresh-token rotation, in the tables 0168 created for Trakt. A
-- connection is the same sealed access/refresh pair with the same claim and reconnect rules; a
-- session is completed by the browser redirect instead of device polling, like MyAnimeList's
-- import-list grant (0096): `device_code` holds the sealed PKCE verifier and state, `user_code`
-- is the fixed marker `browser`, and `verification_url` is X's authorization endpoint.
--
-- `authorize_url` is the full authorization address the user opens (client id, redirect URL,
-- scope, state and S256 challenge). It is longer than `verification_url` admits, carries no
-- verifier, and exists only while the session is pending. Trakt sessions never set it.
ALTER TABLE notification_oauth_sessions ADD COLUMN authorize_url TEXT CHECK(
 authorize_url IS NULL
 OR (status='pending' AND typeof(authorize_url)='text' AND length(authorize_url) BETWEEN 8 AND 2048
     AND substr(authorize_url,1,8)='https://')
);

-- Trakt and X notifications have an authorization flow; nothing else does.
DROP TRIGGER notification_oauth_connections_implementation;
CREATE TRIGGER notification_oauth_connections_implementation BEFORE INSERT ON notification_oauth_connections
WHEN coalesce((SELECT implementation FROM notifications WHERE id=NEW.notification_id),'') NOT IN ('trakt','twitter')
BEGIN SELECT RAISE(ABORT,'notification implementation has no authorization flow'); END;
DROP TRIGGER notification_oauth_sessions_implementation;
CREATE TRIGGER notification_oauth_sessions_implementation BEFORE INSERT ON notification_oauth_sessions
WHEN coalesce((SELECT implementation FROM notifications WHERE id=NEW.notification_id),'') NOT IN ('trakt','twitter')
BEGIN SELECT RAISE(ABORT,'notification implementation has no authorization flow'); END;
