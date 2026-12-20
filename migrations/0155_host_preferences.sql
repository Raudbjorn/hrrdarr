-- One administrator revision covers the whole listener and deployment policy.
CREATE TABLE host_preferences (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL CHECK(revision BETWEEN 1 AND 9007199254740991),
    settings TEXT NOT NULL CHECK(length(CAST(settings AS BLOB))<=65536 AND json_valid(settings))
) STRICT;
INSERT INTO host_preferences VALUES(1,1,'{"bind":"","allowed_hosts":"","trusted_networks":"","url_base":"","proxy":"","tls":"","log_level":"","update_channel":""}');
