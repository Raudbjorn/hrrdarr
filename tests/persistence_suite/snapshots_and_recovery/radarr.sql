CREATE TABLE VersionInfo(Version INTEGER);
INSERT INTO VersionInfo VALUES(243);
CREATE TABLE MovieMetadata(
  Id INTEGER, TmdbId INTEGER, ImdbId TEXT, Title TEXT, CleanTitle TEXT, SortTitle TEXT,
  Year INTEGER, Website TEXT, YouTubeTrailerId TEXT, Popularity REAL, LastInfoSync TEXT,
  Images TEXT, Overview TEXT, Studio TEXT, Certification TEXT, Genres TEXT
);
INSERT INTO MovieMetadata VALUES(
  1, 901234, 'tt9012345', 'Orbit Film', 'orbitfilm', 'orbit film',
  2025, 'https://orbit.example', 'dQw4w9WgXcQ', 87.5, '2025-05-01T12:00:00Z',
  '[{"coverType":"poster","remoteUrl":"https://image.tmdb.org/t/p/original/orbit.jpg"}]',
  'Orbital thriller', 'Nova Pictures', 'PG-13', '["Thriller"]'
);
CREATE TABLE Movies(Id INTEGER, MovieMetadataId INTEGER, Path TEXT, Monitored INTEGER, MovieFileId INTEGER);
INSERT INTO Movies VALUES(1, 1, '/movies/Orbit Film (2025)', 1, 100);
CREATE TABLE MovieFiles(
  Id INTEGER, MovieId INTEGER, RelativePath TEXT, Edition TEXT, OriginalFilePath TEXT,
  ReleaseHash TEXT, Size INTEGER, DateAdded TEXT
);
INSERT INTO MovieFiles VALUES(
  100, 1, 'Orbit.Film.2025.mkv', 'Director''s Cut', '/downloads/Orbit.Film.2025.1080p.mkv',
  'ffeeddcc9988', 2500000, '2025-05-02T01:02:03Z'
);
CREATE TABLE QualityDefinitions(Id INTEGER, Quality INTEGER, Title TEXT, MinSize REAL, MaxSize REAL, PreferredSize REAL);
INSERT INTO QualityDefinitions VALUES(1, 4, 'HDTV-720p Movie Custom', 20.0, 300.0, 220.0);
CREATE TABLE Metadata(Id INTEGER, Enable INTEGER, Name TEXT, Implementation TEXT, ConfigContract TEXT, Settings TEXT);
INSERT INTO Metadata VALUES
  (1, 1, 'Kodi', 'XbmcMetadata', 'XbmcMetadataSettings', '{"movieMetadata":true,"movieImages":true,"certificationCountry":"us"}');
CREATE TABLE MovieTranslations(Id INTEGER, MovieMetadataId INTEGER, Language INTEGER, Title TEXT, CleanTitle TEXT, Overview TEXT);
INSERT INTO MovieTranslations VALUES(1, 1, 2, 'Film Orbite', 'filmorbite', 'Thriller orbital');
CREATE TABLE AlternativeTitles(Id INTEGER, MovieMetadataId INTEGER, Title TEXT, CleanTitle TEXT, SourceType INTEGER, SourceId INTEGER);
INSERT INTO AlternativeTitles VALUES(1, 1, 'Orbital', 'orbital', 1, 55);
CREATE TABLE CustomFilters(Id INTEGER, Type TEXT, Label TEXT, Filters TEXT);
INSERT INTO CustomFilters VALUES(1, 'movies', 'New Thrillers', '[{"key":"year","value":"2025","type":"equal"}]');
CREATE TABLE SubtitleFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, RelativePath TEXT, Extension TEXT, Language INTEGER, LanguageTags TEXT, Title TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO SubtitleFiles VALUES(1, 1, 100, 'Orbit.Film.2025.en.srt', '.srt', 1, '["forced"]', 'English Forced', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE ExtraFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, RelativePath TEXT, Extension TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO ExtraFiles VALUES(1, 1, 100, 'Orbit.Film.2025-trailer.mp4', '.mp4', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE MetadataFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, Consumer TEXT, Type INTEGER, RelativePath TEXT, Extension TEXT, Hash TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO MetadataFiles VALUES(1, 1, 100, 'XbmcMetadata', 1, 'Orbit.Film.2025.nfo', '.nfo', 'cafebabe', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE PendingReleases(Id INTEGER, MovieId INTEGER, Title TEXT, Added TEXT, Release TEXT, ParsedMovieInfo TEXT, AdditionalInfo TEXT, Reason INTEGER);
INSERT INTO PendingReleases VALUES(
  1, 1, 'Orbit.Film.2025.2160p', '2025-05-03T00:00:00Z',
  '{"title":"Orbit.Film.2025","downloadUrl":"https://idx.example/m?apikey=PENDING_SECRET_MOV_1","secret":"PENDING_SECRET_MOV_2"}',
  '{"movieTitle":"Orbit Film"}', '{"password":"PENDING_SECRET_MOV_3"}', 2
);
CREATE TABLE DownloadHistory(Id INTEGER, EventType INTEGER, MovieId INTEGER, DownloadId TEXT, SourceTitle TEXT, Date TEXT, Protocol INTEGER, IndexerId INTEGER, DownloadClientId INTEGER, Release TEXT, Data TEXT);
INSERT INTO DownloadHistory VALUES(
  1, 1, 1, 'dl-mov-1', 'Orbit.Film.2025.1080p', '2025-05-02T00:00:00Z', 1, 2, 2,
  '{"downloadUrl":"https://idx.example/m?token=DLHIST_SECRET_MOV_1","api_key":"DLHIST_SECRET_MOV_2"}',
  '{"client":"Sab","passkey":"DLHIST_SECRET_MOV_3"}'
);
