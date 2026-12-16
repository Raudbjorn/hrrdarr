-- A pending setup record also protects the API if the web directory later disappears.
CREATE TABLE administrator (
 singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
 setup_digest TEXT,
 username TEXT,
 password_hash TEXT,
 CHECK ((setup_digest IS NOT NULL AND length(setup_digest)=64 AND username IS NULL AND password_hash IS NULL)
     OR (setup_digest IS NULL AND username IS NOT NULL AND length(CAST(username AS BLOB)) BETWEEN 1 AND 64
         AND password_hash IS NOT NULL AND password_hash LIKE '$argon2id$%'))
);
