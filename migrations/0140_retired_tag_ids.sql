-- Native and V3 clients keep tag IDs after deletion. Remember only the highest retired ID.
CREATE TABLE retired_tag_ids (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    high_water INTEGER NOT NULL CHECK(high_water BETWEEN 1 AND 9007199254740991)
);
CREATE TRIGGER retire_tag_id AFTER DELETE ON tags BEGIN
    INSERT INTO retired_tag_ids(singleton, high_water) VALUES (1, OLD.id)
    ON CONFLICT(singleton) DO UPDATE SET high_water = max(high_water, excluded.high_water);
END;
