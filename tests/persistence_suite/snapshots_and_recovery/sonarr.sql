CREATE TABLE VersionInfo(Version INTEGER);
INSERT INTO VersionInfo VALUES(241);
CREATE TABLE Series(
  Id INTEGER, TvdbId INTEGER, Title TEXT, CleanTitle TEXT, SortTitle TEXT, TitleSlug TEXT,
  TvRageId INTEGER, Year INTEGER, Path TEXT, Monitored INTEGER, Seasons TEXT,
  AirTime TEXT, LastInfoSync TEXT, Ratings TEXT, Images TEXT, Overview TEXT, Status INTEGER,
  Runtime INTEGER, Network TEXT, Genres TEXT, Actors TEXT
);
INSERT INTO Series VALUES(
  1, 121361, 'Star Show', 'starshow', 'star show', 'star-show',
  4455, 2024, '/tv/Star Show', 1, '[{"seasonNumber":1,"monitored":true}]',
  '21:00', '2025-05-01T12:00:00Z', '{"votes":420,"value":8.5}',
  '[{"coverType":"poster","remoteUrl":"https://artworks.thetvdb.com/banners/star.jpg"}]',
  'Space drama', 0, 45, 'SciFi', '["Drama","Sci-Fi"]', '[{"name":"Ada","character":"Pilot"}]'
);
CREATE TABLE Episodes(
  Id INTEGER, SeriesId INTEGER, SeasonNumber INTEGER, EpisodeNumber INTEGER,
  Title TEXT, Monitored INTEGER, EpisodeFileId INTEGER
);
INSERT INTO Episodes VALUES(10, 1, 1, 1, 'Pilot', 1, 100);
CREATE TABLE EpisodeFiles(
  Id INTEGER, SeriesId INTEGER, RelativePath TEXT, OriginalFilePath TEXT, ReleaseHash TEXT,
  Size INTEGER, DateAdded TEXT
);
INSERT INTO EpisodeFiles VALUES(
  100, 1, 'Season 01/Star.Show.S01E01.mkv', '/downloads/Star.Show.S01E01.1080p.mkv',
  'aabbccdd1122', 1500000, '2025-05-02T01:02:03Z'
);
CREATE TABLE QualityDefinitions(Id INTEGER, Quality INTEGER, Title TEXT, MinSize REAL, MaxSize REAL, PreferredSize REAL);
INSERT INTO QualityDefinitions VALUES(1, 4, 'HDTV-720p Custom', 10.0, 200.0, 150.0);
CREATE TABLE ImportListExclusions(Id INTEGER, TvdbId INTEGER, Title TEXT, Year INTEGER);
INSERT INTO ImportListExclusions VALUES(1, 888001, 'Excluded Series', 2022);
CREATE TABLE Metadata(Id INTEGER, Enable INTEGER, Name TEXT, Implementation TEXT, ConfigContract TEXT, Settings TEXT);
INSERT INTO Metadata VALUES
  (1, 1, 'Kodi', 'XbmcMetadata', 'XbmcMetadataSettings', '{"seriesMetadata":true,"episodeMetadata":true,"seriesImages":false}'),
  (2, 1, 'UnknownMeta', 'ThirdPartyMeta', 'ThirdPartySettings', '{"secretToken":"META_SECRET_901"}');
CREATE TABLE SeriesTranslations(Id INTEGER, SeriesId INTEGER, Language INTEGER, Title TEXT, CleanTitle TEXT, Overview TEXT);
INSERT INTO SeriesTranslations VALUES(1, 1, 2, 'Spectacle Etoile', 'spectacleetoile', 'Drame spatial');
CREATE TABLE CustomFilters(Id INTEGER, Type TEXT, Label TEXT, Filters TEXT);
INSERT INTO CustomFilters VALUES(1, 'series', 'Ongoing SciFi', '[{"key":"status","value":"continuing","type":"equal"}]');
CREATE TABLE SubtitleFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, RelativePath TEXT, Extension TEXT, Language INTEGER, LanguageTags TEXT, Title TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO SubtitleFiles VALUES(1, 1, 100, 1, 'Season 01/Star.Show.S01E01.en.srt', '.srt', 1, '["sdh"]', 'English SDH', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE ExtraFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, RelativePath TEXT, Extension TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO ExtraFiles VALUES(1, 1, 100, 1, 'Season 01/Star.Show.S01E01.nfo.bak', '.bak', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE MetadataFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, Consumer TEXT, Type INTEGER, RelativePath TEXT, Extension TEXT, Hash TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO MetadataFiles VALUES(1, 1, 100, 1, 'XbmcMetadata', 1, 'tvshow.nfo', '.nfo', 'deadbeef', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE SceneMappings(Id INTEGER, Title TEXT, ParseTerm TEXT, SearchTerm TEXT, TvdbId INTEGER, SeasonNumber INTEGER, SceneSeasonNumber INTEGER, FilterRegex TEXT, Comment TEXT, Type TEXT);
INSERT INTO SceneMappings VALUES(1, 'Star.Show.US', 'starshowus', 'Star Show US', 121361, 1, 1, NULL, 'US alias', 'Services');
CREATE TABLE PendingReleases(Id INTEGER, SeriesId INTEGER, Title TEXT, Added TEXT, Release TEXT, ParsedEpisodeInfo TEXT, AdditionalInfo TEXT, Reason INTEGER);
INSERT INTO PendingReleases VALUES(
  1, 1, 'Star.Show.S01E02.1080p', '2025-05-03T00:00:00Z',
  '{"title":"Star.Show.S01E02","downloadUrl":"https://idx.example/get?apikey=PENDING_SECRET_TV_1","apiKey":"PENDING_SECRET_TV_2","link":"https://idx.example/a?k=LINK_SECRET","refs":["https://idx.example/b?k=ARRAY_SECRET"]}',
  '{"seriesTitle":"Star Show"}', '{"passkey":"PENDING_SECRET_TV_3"}', 1
);
CREATE TABLE DownloadHistory(Id INTEGER, EventType INTEGER, SeriesId INTEGER, DownloadId TEXT, SourceTitle TEXT, Date TEXT, Protocol INTEGER, IndexerId INTEGER, DownloadClientId INTEGER, Release TEXT, Data TEXT);
INSERT INTO DownloadHistory VALUES(
  1, 1, 1, 'dl-tv-1', 'Star.Show.S01E01.1080p', '2025-05-02T00:00:00Z', 2, 1, 1,
  '{"guid":"https://idx.example/dl?passkey=DLHIST_SECRET_TV_1","token":"DLHIST_SECRET_TV_2"}',
  '{"indexer":"Idx","cookie":"DLHIST_SECRET_TV_3"}'
);
