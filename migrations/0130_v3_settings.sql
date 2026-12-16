-- Only the country of future movie metadata selections changes. Existing facts are
-- refreshed by ordinary metadata jobs, never rewritten by a settings request.
CREATE TABLE movie_certification_settings (
 id INTEGER PRIMARY KEY CHECK(id=1),
 country TEXT NOT NULL CHECK(country IN ('au','br','ca','fr','de','gb','in','ie','it','nz','ro','es','us'))
) STRICT;
INSERT INTO movie_certification_settings VALUES (1,'us');

CREATE TABLE ui_accessibility_settings (
 media_type TEXT PRIMARY KEY CHECK(media_type IN ('tv','movies')),
 color_impaired INTEGER NOT NULL DEFAULT 0 CHECK(color_impaired IN (0,1))
) STRICT;
INSERT INTO ui_accessibility_settings(media_type) VALUES ('tv'),('movies');
