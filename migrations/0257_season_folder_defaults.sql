-- The reference imports into "Season N" by default, but a fresh install had no season
-- folder format, so even season-folder series imported flat (#648). Only rows that
-- naming_defaults (0238) left untouched get the reference defaults: revision 2 with the
-- exact seeded episode formats. A user who saved settings with renaming disabled and a
-- null season format keeps that choice; saved rows differ in revision or formats.
UPDATE naming_settings SET
 season_folder_format=coalesce(season_folder_format,'Season {season}'),
 specials_folder_format=coalesce(specials_folder_format,'Specials'),
 revision=revision+1
WHERE domain='tv' AND rename_enabled=0 AND season_folder_format IS NULL
  AND revision=2
  AND standard_episode_format='{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'
  AND daily_episode_format='{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]'
  AND anime_episode_format='{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'
  AND multi_episode_style=5;
