-- Keep 0295 snapshot IDs and metadata intact. Only locally discovered rows are
-- retired by rescan or file deletion. A companion row never authorizes unlink.
ALTER TABLE subtitle_files ADD COLUMN size INTEGER CHECK(size>=0);
ALTER TABLE subtitle_files ADD COLUMN locally_discovered INTEGER NOT NULL DEFAULT 0 CHECK(locally_discovered IN (0,1));
ALTER TABLE other_extra_files ADD COLUMN size INTEGER CHECK(size>=0);
ALTER TABLE other_extra_files ADD COLUMN locally_discovered INTEGER NOT NULL DEFAULT 0 CHECK(locally_discovered IN (0,1));
CREATE INDEX subtitle_files_episode ON subtitle_files(episode_file_id);
CREATE INDEX subtitle_files_movie ON subtitle_files(movie_file_id);
CREATE INDEX other_extra_files_episode ON other_extra_files(episode_file_id);
CREATE INDEX other_extra_files_movie ON other_extra_files(movie_file_id);
CREATE TRIGGER retire_episode_companions BEFORE DELETE ON episode_files BEGIN
    DELETE FROM subtitle_files WHERE episode_file_id=OLD.id AND locally_discovered=1;
    DELETE FROM other_extra_files WHERE episode_file_id=OLD.id AND locally_discovered=1;
END;
CREATE TRIGGER retire_movie_companions BEFORE DELETE ON movie_files BEGIN
    DELETE FROM subtitle_files WHERE movie_file_id=OLD.id AND locally_discovered=1;
    DELETE FROM other_extra_files WHERE movie_file_id=OLD.id AND locally_discovered=1;
END;
