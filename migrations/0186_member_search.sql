-- Explicit single-member adds may request a search without monitoring the collection.
ALTER TABLE collection_search_requests ADD COLUMN single_member INTEGER NOT NULL DEFAULT 0
 CHECK(single_member IN (0,1));
CREATE TRIGGER collection_member_search_origin BEFORE UPDATE OF single_member ON collection_search_requests
 WHEN NEW.single_member!=OLD.single_member BEGIN SELECT RAISE(ABORT,'immutable search origin'); END;
DROP TRIGGER collection_search_requests_insert;
CREATE TRIGGER collection_search_requests_insert BEFORE INSERT ON collection_search_requests BEGIN
 SELECT CASE WHEN NEW.single_member=1 AND (NEW.collection_id IS NULL OR NEW.refresh_command_id IS NOT NULL)
 THEN RAISE(ABORT,'explicit member search requires a collection')
 WHEN NEW.status!='pending' OR (NEW.collection_id IS NOT NULL AND NOT EXISTS(
  SELECT 1 FROM movies m JOIN movie_collection_members cm ON cm.metadata_id=m.metadata_id
   LEFT JOIN movie_collection_settings s ON s.collection_id=cm.collection_id
  WHERE m.id=NEW.movie_id AND cm.collection_id=NEW.collection_id AND
    ((NEW.single_member=0 AND s.monitored=1 AND s.search_on_add=1)
     OR (NEW.single_member=1 AND m.monitored=1))))
 THEN RAISE(ABORT,'collection search intent requires a search-on-add collection member')
 WHEN NEW.collection_id IS NULL AND (NEW.refresh_command_id IS NOT NULL OR NOT EXISTS(
  SELECT 1 FROM movie_discovery_additions a JOIN movies m ON m.id=a.movie_id
  WHERE a.movie_id=NEW.movie_id AND a.search_on_add=1 AND m.monitored=1))
 THEN RAISE(ABORT,'discovery search intent requires a monitored search-on-add discovery addition') END;
END;
