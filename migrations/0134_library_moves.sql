-- Preview rows expire. Admitted items retain one immutable, typed path plan.
-- Each item commits independently, and attention retains the reservation.
CREATE TABLE library_moves (
 batch_id TEXT NOT NULL CHECK(length(batch_id)=36),
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 owner_id INTEGER NOT NULL CHECK(owner_id>0),
 root_id INTEGER NOT NULL CHECK(root_id>0),
 old_path TEXT NOT NULL,
 new_path TEXT NOT NULL,
 plan_json TEXT NOT NULL CHECK(json_valid(plan_json) AND length(CAST(plan_json AS BLOB))<=262144),
 stage_json TEXT CHECK(stage_json IS NULL OR json_valid(stage_json)),
 stage_entries_json TEXT CHECK(stage_entries_json IS NULL OR
   (stage_json IS NOT NULL AND json_valid(stage_entries_json) AND json_type(stage_entries_json)='object'
    AND length(CAST(stage_entries_json AS BLOB))<=524288)),
 created_at INTEGER NOT NULL,
 phase TEXT NOT NULL CHECK(phase IN ('preview','queued','moving','attention','complete','cancelled')),
 error_code TEXT,
 PRIMARY KEY(batch_id,owner_id)
) STRICT;
CREATE INDEX library_moves_due ON library_moves(phase,created_at,batch_id,owner_id);
CREATE UNIQUE INDEX library_moves_active_owner ON library_moves(media_type,owner_id) WHERE phase IN ('queued','moving','attention');
CREATE UNIQUE INDEX library_moves_active_path ON library_moves(new_path) WHERE phase IN ('queued','moving','attention');
CREATE VIEW moving_owners AS SELECT media_type,owner_id,root_id,old_path,new_path FROM library_moves WHERE phase IN ('queued','moving','attention');
CREATE VIEW moving_paths AS SELECT old_path AS path FROM moving_owners UNION ALL SELECT new_path FROM moving_owners;
CREATE TRIGGER library_moves_immutable BEFORE UPDATE OF batch_id,media_type,owner_id,root_id,old_path,new_path,plan_json,created_at ON library_moves
BEGIN SELECT RAISE(ABORT,'immutable library move'); END;
CREATE TRIGGER library_move_root BEFORE DELETE ON root_folders
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE root_id=OLD.id OR substr(old_path,1,length(OLD.path)+1)=OLD.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_import BEFORE UPDATE OF phase ON import_journal
WHEN NEW.phase='staging' AND EXISTS(SELECT 1 FROM operations o,moving_paths p WHERE o.id=NEW.operation_id AND
 (substr(o.destination,1,length(p.path)+1)=p.path||'/' OR substr(o.source,1,length(p.path)+1)=p.path||'/'))
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_delete BEFORE INSERT ON file_deletions
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type=NEW.media_type AND owner_id=NEW.owner_id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_rescan BEFORE INSERT ON rescan_commands
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE (media_type='tv' AND owner_id=NEW.series_id) OR (media_type='movies' AND owner_id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_rename BEFORE INSERT ON rename_command_targets
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE (media_type='tv' AND owner_id=NEW.series_id) OR (media_type='movies' AND owner_id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_series_insert BEFORE INSERT ON series
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=NEW.id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_series_update BEFORE UPDATE OF path,id ON series
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=OLD.id) OR
 EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=NEW.id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_series_delete BEFORE DELETE ON series
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_episode_files_insert BEFORE INSERT ON episode_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=NEW.series_id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_episode_files_update BEFORE UPDATE OF path,series_id ON episode_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=OLD.series_id) OR
 EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=NEW.series_id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_episode_files_delete BEFORE DELETE ON episode_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=OLD.series_id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movies_insert BEFORE INSERT ON movies
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=NEW.id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movies_update BEFORE UPDATE OF path,id ON movies
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=OLD.id) OR
 EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=NEW.id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movies_delete BEFORE DELETE ON movies
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movie_files_insert BEFORE INSERT ON movie_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=NEW.movie_id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movie_files_update BEFORE UPDATE OF path,movie_id ON movie_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=OLD.movie_id) OR
 EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=NEW.movie_id) OR
 EXISTS(SELECT 1 FROM moving_paths p WHERE substr(NEW.path||'/',1,length(p.path)+1)=p.path||'/' OR substr(p.path||'/',1,length(NEW.path)+1)=NEW.path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movie_files_delete BEFORE DELETE ON movie_files
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=OLD.movie_id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;

-- Integer SQLite row IDs can be reused. A stale preview cannot authorize a
-- later membership, even if its external identity and path are unchanged.
CREATE TABLE library_move_incarnations (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 media_type TEXT NOT NULL,
 owner_id INTEGER NOT NULL,
 UNIQUE(media_type,owner_id)
) STRICT;
INSERT INTO library_move_incarnations(media_type,owner_id) SELECT 'tv',id FROM series UNION ALL SELECT 'movies',id FROM movies;
CREATE TRIGGER move_series_added AFTER INSERT ON series BEGIN
 INSERT INTO library_move_incarnations(media_type,owner_id) VALUES('tv',NEW.id);
END;
CREATE TRIGGER move_series_removed AFTER DELETE ON series BEGIN
 DELETE FROM library_move_incarnations WHERE media_type='tv' AND owner_id=OLD.id;
END;
CREATE TRIGGER move_movie_added AFTER INSERT ON movies BEGIN
 INSERT INTO library_move_incarnations(media_type,owner_id) VALUES('movies',NEW.id);
END;
CREATE TRIGGER move_movie_removed AFTER DELETE ON movies BEGIN
 DELETE FROM library_move_incarnations WHERE media_type='movies' AND owner_id=OLD.id;
END;

-- New work must not acquire a stale declaration between publication and
-- commit, including a retry while the operator is inspecting a conflict.
CREATE TRIGGER library_move_root_insert BEFORE INSERT ON root_folders
WHEN EXISTS(SELECT 1 FROM moving_paths WHERE substr(NEW.path||'/',1,length(path)+1)=path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_root_update BEFORE UPDATE ON root_folders
WHEN EXISTS(SELECT 1 FROM moving_owners WHERE root_id=OLD.id OR substr(old_path,1,length(OLD.path)+1)=OLD.path||'/')
 OR EXISTS(SELECT 1 FROM moving_paths WHERE substr(NEW.path||'/',1,length(path)+1)=path||'/')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_series_identity BEFORE UPDATE OF tvdb_id ON series
WHEN OLD.tvdb_id IS NOT NEW.tvdb_id AND EXISTS(SELECT 1 FROM moving_owners WHERE media_type='tv' AND owner_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_movie_identity BEFORE UPDATE OF metadata_id ON movies
WHEN OLD.metadata_id!=NEW.metadata_id AND EXISTS(SELECT 1 FROM moving_owners WHERE media_type='movies' AND owner_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_catalog_identity BEFORE UPDATE OF tmdb_id ON movie_metadata
WHEN OLD.tmdb_id IS NOT NEW.tmdb_id AND EXISTS(SELECT 1 FROM moving_owners a JOIN movies m ON m.id=a.owner_id WHERE a.media_type='movies' AND m.metadata_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_manual_import BEFORE INSERT ON manual_import_commands
WHEN EXISTS(SELECT 1 FROM operations o,moving_paths p WHERE o.id=NEW.operation_id AND
 (substr(o.destination,1,length(p.path)+1)=p.path||'/' OR substr(o.source,1,length(p.path)+1)=p.path||'/'))
BEGIN SELECT RAISE(ABORT,'library move active'); END;
CREATE TRIGGER library_move_stage_immutable BEFORE UPDATE OF stage_json ON library_moves
WHEN OLD.stage_json IS NOT NULL OR OLD.phase!='moving' OR NEW.phase!='moving'
BEGIN SELECT RAISE(ABORT,'immutable library move stage'); END;
CREATE TRIGGER library_move_entries_immutable BEFORE UPDATE OF stage_entries_json ON library_moves
WHEN OLD.stage_json IS NULL OR OLD.stage_entries_json IS NOT NULL OR OLD.phase!='moving' OR NEW.phase!='moving'
BEGIN SELECT RAISE(ABORT,'immutable library move entries'); END;
CREATE TRIGGER library_move_transition BEFORE UPDATE OF phase ON library_moves
WHEN NOT ((OLD.phase='preview' AND NEW.phase='queued') OR (OLD.phase='queued' AND NEW.phase IN ('cancelled','moving'))
 OR (OLD.phase='moving' AND NEW.phase IN ('attention','complete')) OR (OLD.phase='attention' AND NEW.phase='moving'))
BEGIN SELECT RAISE(ABORT,'invalid library move transition'); END;
CREATE TRIGGER library_move_active_retained BEFORE DELETE ON library_moves
WHEN OLD.phase IN ('queued','moving','attention')
BEGIN SELECT RAISE(ABORT,'library move active'); END;
