-- The reference imports into "Season N" by default, but a fresh install had no season
-- folder format, so even season-folder series imported flat (#648). Settings nobody has
-- saved yet get the reference defaults; saved settings keep their values.
UPDATE naming_settings SET
 season_folder_format=coalesce(season_folder_format,'Season {season}'),
 specials_folder_format=coalesce(specials_folder_format,'Specials'),
 revision=revision+1
WHERE domain='tv' AND rename_enabled=0 AND season_folder_format IS NULL;
