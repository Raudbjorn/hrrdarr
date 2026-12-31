-- Snapshot targets before file detach or the next queue refresh. No guessed
-- episode or movie for client-only jobs without a local submission receipt.
CREATE TABLE history_actions (
 id INTEGER PRIMARY KEY,
 version INTEGER NOT NULL DEFAULT 1 CHECK(version=1),
 occurred_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
 media_type TEXT NOT NULL CHECK(media_type IN ('episode','movie')),
 episode_id INTEGER,
 movie_id INTEGER,
 title TEXT NOT NULL,
 rename_id TEXT REFERENCES rename_events(id),
 root TEXT,
 candidate_id TEXT,
 download_id TEXT,
 release_title TEXT,
 reason TEXT,
 CHECK((media_type='episode' AND episode_id IS NOT NULL AND movie_id IS NULL) OR
       (media_type='movie' AND movie_id IS NOT NULL AND episode_id IS NULL)),
 CHECK((rename_id IS NOT NULL AND root IS NOT NULL AND candidate_id IS NULL AND reason IS NULL) OR
       (rename_id IS NULL AND candidate_id IS NOT NULL AND download_id IS NOT NULL AND release_title IS NOT NULL AND reason IS NOT NULL))
) STRICT;
CREATE INDEX history_actions_order ON history_actions(occurred_at DESC,id DESC);
CREATE INDEX history_actions_receipt ON history_actions(candidate_id) WHERE candidate_id IS NOT NULL;

CREATE TRIGGER history_rename AFTER INSERT ON rename_events BEGIN
 INSERT INTO history_actions(occurred_at,media_type,episode_id,movie_id,title,rename_id,root)
 SELECT NEW.occurred_at,'episode',e.id,NULL,s.title,NEW.id,s.path
 FROM series s JOIN episodes e ON e.series_id=s.id
 WHERE s.id=NEW.series_id AND e.episode_file_id IS NOT NULL AND (NEW.kind='folder' OR e.episode_file_id=NEW.file_id)
 UNION ALL
 SELECT NEW.occurred_at,'movie',NULL,m.id,d.title,NEW.id,m.path
 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=NEW.movie_id;
END;

CREATE TRIGGER history_ignore_insert AFTER INSERT ON queue_choices WHEN NEW.action='ignore' AND NEW.status='confirmed' BEGIN
 INSERT INTO history_actions(media_type,episode_id,movie_id,title,candidate_id,download_id,release_title,reason)
 SELECT CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END,a.episode_id,r.movie_id,
        coalesce(s.title,d.title),r.id,NEW.hash,r.title,'Ignored by user'
 FROM rss_candidates r LEFT JOIN rss_candidate_episodes a ON a.candidate_id=r.id
 LEFT JOIN episodes e ON e.id=a.episode_id LEFT JOIN series s ON s.id=e.series_id
 LEFT JOIN movies m ON m.id=r.movie_id LEFT JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE r.id=NEW.candidate_id AND (s.id IS NOT NULL OR d.id IS NOT NULL);
END;
CREATE TRIGGER history_ignore_update AFTER UPDATE ON queue_choices
 WHEN NEW.action='ignore' AND NEW.status='confirmed' AND (OLD.action!='ignore' OR OLD.status!='confirmed' OR OLD.command_id!=NEW.command_id) BEGIN
 INSERT INTO history_actions(media_type,episode_id,movie_id,title,candidate_id,download_id,release_title,reason)
 SELECT CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END,a.episode_id,r.movie_id,
        coalesce(s.title,d.title),r.id,NEW.hash,r.title,'Ignored by user'
 FROM rss_candidates r LEFT JOIN rss_candidate_episodes a ON a.candidate_id=r.id
 LEFT JOIN episodes e ON e.id=a.episode_id LEFT JOIN series s ON s.id=e.series_id
 LEFT JOIN movies m ON m.id=r.movie_id LEFT JOIN movie_metadata d ON d.id=m.metadata_id
 WHERE r.id=NEW.candidate_id AND (s.id IS NOT NULL OR d.id IS NOT NULL);
END;
