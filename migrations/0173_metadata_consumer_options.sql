-- Writer options (#126): the per-writer choices Sonarr and Radarr offer (which documents and images
-- a writer produces, Kodi's episode guide, URL lines, collection name and movie.nfo naming). Stored
-- as a JSON object of booleans; the application accepts only the keys that apply to each writer and
-- fills the upstream defaults for absent ones, so '{}' keeps today's output apart from the Kodi
-- episode guide, which upstream leaves off unless asked for.
ALTER TABLE metadata_consumers ADD COLUMN options_json TEXT NOT NULL DEFAULT '{}'
 CHECK(json_valid(options_json) AND json_type(options_json)='object' AND length(options_json)<=1024);
-- A Kodi TV writer already enabled has been writing the episode guide; it keeps doing so.
UPDATE metadata_consumers SET options_json='{"series_episode_guide":true}'
 WHERE media_type='tv' AND implementation='kodi' AND enabled=1;
