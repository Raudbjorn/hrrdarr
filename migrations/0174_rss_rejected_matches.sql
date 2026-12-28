-- Display-only matches must not claim a target or prevent library removal.
CREATE TABLE rss_rejected_matches (
    candidate_id TEXT PRIMARY KEY NOT NULL REFERENCES rss_candidates(id) ON DELETE CASCADE,
    episode_id INTEGER REFERENCES episodes(id) ON DELETE CASCADE,
    movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
    CHECK ((episode_id IS NULL) <> (movie_id IS NULL))
);
CREATE INDEX rss_rejected_by_episode ON rss_rejected_matches(episode_id);
CREATE INDEX rss_rejected_by_movie ON rss_rejected_matches(movie_id);
CREATE TRIGGER rss_rejected_match_admit BEFORE INSERT ON rss_rejected_matches BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM rss_candidates WHERE id=NEW.candidate_id AND status='rejected'
          AND command_id IS NOT NULL AND series_id IS NULL AND movie_id IS NULL
          AND media_type=CASE WHEN NEW.movie_id IS NULL THEN 'tv' ELSE 'movies' END
    ) THEN RAISE(ABORT,'invalid rejected RSS match') END;
END;
