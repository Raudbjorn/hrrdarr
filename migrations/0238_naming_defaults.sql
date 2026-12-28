-- Every episode format was empty, so turning on renaming renamed nothing (#447). Settings nobody has
-- saved yet get working formats. Saved settings stay; there an empty daily or anime format now uses the
-- standard one.
UPDATE naming_settings SET
 standard_episode_format=coalesce(standard_episode_format,'{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'),
 daily_episode_format=coalesce(daily_episode_format,'{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]'),
 anime_episode_format=coalesce(anime_episode_format,'{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'),
 multi_episode_style=coalesce(multi_episode_style,5),
 revision=revision+1
WHERE domain='tv' AND revision=1 AND rename_enabled=0;
